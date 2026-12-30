//! Reads the logs of containers, and merges them in the order of their time.

use std::{
    cmp::Ordering,
    collections::{HashMap, VecDeque},
    future::poll_fn,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use futures_util::{FutureExt as _, StreamExt as _};
use jiff::Timestamp;
use tokio::{
    sync::{mpsc, watch as state},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    Error,
    connection::Connection,
    lines::{End, Lines},
    object::Object,
    pods::{ContainerStatus, Selection, containers},
    request::Call,
    resource::{ObjectKey, ObjectRef, ResourceType},
    watch::{Objects, watch},
};

/// The number of logs that one stream reads at the same time. Each log needs a
/// connection to the API server.
const MOST_LOGS: usize = 100;
/// The longest line, in bytes. A longer line arrives in parts.
const LONGEST_LINE: usize = 1 << 20;
/// The number of lines in one update.
const MOST_LINES: usize = 1000;
/// The number of updates that wait for the app.
const WAITING_UPDATES: usize = 4;
/// The number of lines that one log delivers together.
const CHUNK_LINES: usize = 256;
/// The number of chunks of one log that wait for the other logs.
const WAITING_CHUNKS: usize = 4;
/// The time for which the lines of the other logs wait for a log that was active.
/// Within this time, the lines are in the right order.
const ORDER_DELAY: Duration = Duration::from_millis(300);
/// The same time for a log that the API server does not deliver yet.
const OPEN_DELAY: Duration = Duration::from_secs(3);
/// The shortest time between two updates.
const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
/// The time until the crate asks again for a log that ended while its container
/// runs, or that is not ready.
const RETRY_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_RETRY_PAUSE: Duration = Duration::from_secs(30);
/// The time after which the crate ends the log of a container that no longer exists.
const GONE_GRACE: Duration = Duration::from_secs(30);

/// Selects a part of a log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogQuery {
    /// The container. `None` selects all containers of the pods.
    pub container: Option<String>,
    /// Whether to read the log of the container before its last restart.
    pub is_previous: bool,
    /// The start of the time range.
    pub since: Option<Timestamp>,
    /// The end of the time range.
    pub until: Option<Timestamp>,
    /// The number of lines from the end of each container.
    pub tail: Option<u32>,
    /// Whether to wait for new lines, new containers, and new pods.
    pub is_following: bool,
}

/// The container that wrote a line.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogSource {
    /// The pod.
    pub pod: String,
    /// The container.
    pub container: String,
}

/// A line of a log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    /// The container that wrote the line.
    pub source: Arc<LogSource>,
    /// The time at which the container wrote the line.
    pub time: Option<Timestamp>,
    /// The text without the line break. It can contain control sequences.
    pub text: String,
}

/// A part of a stream of logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogUpdate {
    /// The next lines in the order of their time.
    Lines(Vec<LogLine>),
    /// A log is not readable. The other logs continue. While the query follows the
    /// logs, the crate tries again after a problem of the network.
    Failed {
        /// The container. `None` means the search for the pods.
        source: Option<Arc<LogSource>>,
        /// The reason.
        error: Error,
    },
}

/// Prepares the logs of an object. The caller must run the returned task.
pub(crate) fn read_logs(
    connection: Arc<Connection>,
    target: ObjectRef,
    query: LogQuery,
) -> (
    impl Future<Output = ()> + Send + 'static,
    mpsc::Receiver<LogUpdate>,
) {
    let (output, receiver) = mpsc::channel(WAITING_UPDATES);
    let task = async move {
        if let Err(error) = run(connection, &target, query, &output).await {
            let failure = LogUpdate::Failed {
                source: None,
                error,
            };
            let _ = output.send(failure).await;
        }
    };
    (task, receiver)
}

async fn run(
    connection: Arc<Connection>,
    target: &ObjectRef,
    query: LogQuery,
    output: &mpsc::Sender<LogUpdate>,
) -> Result<(), Error> {
    let mut selection = Selection::of(&connection, target).await?;
    let (lanes, new_lanes) = mpsc::unbounded_channel();
    let (failures, new_failures) = mpsc::unbounded_channel();
    let is_following = query.is_following && !query.is_previous;
    let mut readers = Readers {
        connection: connection.clone(),
        query: Arc::new(LogQuery {
            is_following,
            ..query
        }),
        lanes,
        failures,
        tasks: JoinSet::new(),
        is_full: false,
    };
    let merger = Merger {
        lanes: Vec::new(),
        new_lanes: Some(new_lanes),
        failures: Some(new_failures),
        output,
        batch: Vec::new(),
        next_update: Instant::now(),
    };
    if is_following {
        tokio::select! {
            () = merger.run() => {}
            () = readers.follow(selection) => {}
        }
        return Ok(());
    }
    let pods = selection.list(&connection).await?;
    for pod in &pods {
        for container in readers.selected(pod) {
            let has_log = match readers.query.is_previous {
                true => container.restarts > 0,
                false => container.has_started,
            };
            if has_log {
                readers.start(pod, container.name);
            }
        }
    }
    let _tasks = std::mem::take(&mut readers.tasks);
    // The merger ends after the last reader.
    drop(readers);
    merger.run().await;
    Ok(())
}

/// The state of the container run that a log belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Ended,
    /// The API server has only the log of a later run, or the pod is deleted.
    Gone,
}

/// One run of a container. A restart starts another run with an empty log.
struct Run {
    restarts: u64,
    phase: state::Sender<Phase>,
}

/// The known containers of a pod.
struct KnownPod {
    uid: String,
    runs: HashMap<String, Run>,
}

impl Drop for KnownPod {
    fn drop(&mut self) {
        for run in self.runs.values() {
            run.phase.send_replace(Phase::Gone);
        }
    }
}

/// Reads one log in each task.
struct Readers {
    connection: Arc<Connection>,
    query: Arc<LogQuery>,
    lanes: mpsc::UnboundedSender<mpsc::Receiver<Vec<LogLine>>>,
    failures: mpsc::UnboundedSender<LogUpdate>,
    tasks: JoinSet<()>,
    is_full: bool,
}

impl Readers {
    fn selected<'a>(&self, pod: &'a Object) -> Vec<ContainerStatus<'a>> {
        let mut containers = containers(pod);
        if let Some(name) = &self.query.container {
            containers.retain(|container| container.name == name);
        }
        containers
    }

    /// Starts to read the log of a container.
    fn start(&mut self, pod: &Object, container: &str) -> state::Sender<Phase> {
        let (phase, phases) = state::channel(Phase::Running);
        while self.tasks.try_join_next().is_some() {}
        if self.tasks.len() >= MOST_LOGS {
            if !std::mem::replace(&mut self.is_full, true) {
                self.fail(
                    None,
                    Error::NotPossible(format!(
                        "The view shows only {MOST_LOGS} containers at the same time. \
                         Select one container to see the others"
                    )),
                );
            }
            return phase;
        }
        let (lines, lane) = mpsc::channel(WAITING_CHUNKS);
        let reader = Reader {
            connection: self.connection.clone(),
            query: self.query.clone(),
            pod: ObjectRef::new(ResourceType::pods(), pod.namespace(), pod.name()),
            source: Arc::new(LogSource {
                pod: pod.name().to_owned(),
                container: container.to_owned(),
            }),
            lines,
            failures: self.failures.clone(),
            phases,
            position: Position::default(),
        };
        // An error means that the app dropped the stream.
        let _ = self.lanes.send(lane);
        self.tasks.spawn(reader.run());
        phase
    }

    fn fail(&self, source: Option<Arc<LogSource>>, error: Error) {
        let _ = self.failures.send(LogUpdate::Failed { source, error });
    }

    /// Reads the logs of all present and later pods. The function never ends.
    async fn follow(&mut self, mut selection: Selection) {
        let resource = ResourceType::pods();
        let connection = self.connection.clone();
        let format = Objects::of(&resource);
        let (task, receiver) = watch(connection.clone(), format, &resource, &selection.query);
        let mut updates = receiver.with_session(None);
        let mut known: HashMap<ObjectKey, KnownPod> = HashMap::new();
        let follow = async {
            while let Some(update) = updates.next().await {
                if let crate::WatchState::Interrupted(error) = update.state {
                    self.fail(None, error);
                }
                for key in update.removed {
                    known.remove(&key);
                }
                for pod in update.changed {
                    match selection.contains(&connection, &pod).await {
                        Ok(true) => self.update(&mut known, &pod),
                        Ok(false) => {}
                        Err(error) => self.fail(None, error),
                    }
                }
            }
        };
        tokio::join!(task, follow);
    }

    /// Compares a pod with its known runs, and starts the new ones.
    fn update(&mut self, known: &mut HashMap<ObjectKey, KnownPod>, pod: &Object) {
        // Another pod can take the name of a deleted one.
        known.retain(|key, known| key != pod.key() || known.uid == pod.uid());
        let entry = known.entry(pod.key().clone()).or_insert_with(|| KnownPod {
            uid: pod.uid().to_owned(),
            runs: HashMap::new(),
        });
        for container in self.selected(pod) {
            if !container.has_started {
                continue;
            }
            let run = match entry.runs.get(container.name) {
                Some(run) if run.restarts == container.restarts => run,
                previous => {
                    if let Some(previous) = previous {
                        previous.phase.send_replace(Phase::Gone);
                    }
                    let run = Run {
                        restarts: container.restarts,
                        phase: self.start(pod, container.name),
                    };
                    entry.runs.insert(container.name.to_owned(), run);
                    &entry.runs[container.name]
                }
            };
            let phase = match container.is_running {
                true => Phase::Running,
                false => Phase::Ended,
            };
            run.phase.send_if_modified(|current| {
                let is_new = *current != phase;
                *current = phase;
                is_new
            });
        }
    }
}

/// The last line that a reader delivered. A log can contain several lines with
/// the same time.
#[derive(Clone, Copy, Default)]
struct Position {
    time: Option<Timestamp>,
    count: usize,
}

/// Reads one log.
struct Reader {
    connection: Arc<Connection>,
    query: Arc<LogQuery>,
    pod: ObjectRef,
    source: Arc<LogSource>,
    lines: mpsc::Sender<Vec<LogLine>>,
    failures: mpsc::UnboundedSender<LogUpdate>,
    phases: state::Receiver<Phase>,
    position: Position,
}

/// The reason why a reader stops.
enum Stop {
    /// The log is complete.
    Complete,
    /// The connection failed, or the app asked for new connections.
    Interrupted,
    /// The rest is outside of the time range, or nobody reads the lines.
    Finished,
}

impl Reader {
    async fn run(mut self) {
        let mut pause = RETRY_PAUSE;
        let mut has_failed = false;
        loop {
            let result = self.read().await;
            let phase = *self.phases.borrow();
            let can_continue = self.query.is_following
                && match &result {
                    Ok(Stop::Finished) | Err(Error::NotFound(_) | Error::Forbidden(_)) => false,
                    // An invalid request means that the container did not start.
                    Ok(Stop::Complete) | Err(Error::Invalid(_)) => phase == Phase::Running,
                    _ => phase != Phase::Gone,
                };
            let failure = match result {
                Ok(_) => None,
                // The pod no longer exists, or the container starts soon.
                Err(Error::NotFound(_)) if self.query.is_following => None,
                Err(Error::Invalid(_)) if can_continue => None,
                Err(error) => Some(error),
            };
            let was_failed = std::mem::replace(&mut has_failed, failure.is_some());
            match failure {
                None => pause = RETRY_PAUSE,
                Some(error) if !was_failed => {
                    let source = Some(self.source.clone());
                    let _ = self.failures.send(LogUpdate::Failed { source, error });
                }
                Some(_) => {}
            }
            if !can_continue {
                return;
            }
            // The state of a container often arrives after the end of its log.
            let changed = self.phases.wait_for(|current| *current != phase);
            let _ = timeout(pause, changed).await;
            if *self.phases.borrow() == Phase::Gone {
                return;
            }
            pause = (pause * 2).min(LONGEST_RETRY_PAUSE);
        }
    }

    fn call(&self) -> Call {
        let query = &self.query;
        let call = Call::get(self.pod.subresource("log"))
            .query("container", &self.source.container)
            .query("timestamps", "true")
            .query_if("follow", query.is_following.then_some("true"))
            .query_if("previous", query.is_previous.then_some("true"));
        let since = self.position.time.or(query.since);
        let tail = query.tail.filter(|_| self.position.time.is_none());
        call.query_if("sinceTime", since.map(|time| time.to_string()))
            .query_if("tailLines", tail.map(|lines| lines.to_string()))
    }

    /// Reads the log from the last position until it ends.
    async fn read(&mut self) -> Result<Stop, Error> {
        let mut renewals = self.connection.renewals();
        let body = self.connection.stream(&self.call()).await?;
        // The merger must not wait longer for the first line of a silent log.
        if self.lines.send(Vec::new()).await.is_err() {
            return Ok(Stop::Finished);
        }
        let mut lines = Lines::with_limit(body, LONGEST_LINE);
        // The API server starts at a full second, so it repeats some lines.
        let mut repeated = self.position;
        let mut phases = self.phases.clone();
        let mut gone = std::pin::pin!(async move {
            if phases
                .wait_for(|phase| *phase == Phase::Gone)
                .await
                .is_err()
            {
                // Nobody follows the pod of a finite log.
                std::future::pending::<()>().await;
            }
            sleep(GONE_GRACE).await;
        });
        let mut chunk = Vec::new();
        loop {
            // The reader sends its lines before it waits.
            let next = lines
                .next()
                .now_or_never()
                .map(|line| line.map(<[u8]>::to_vec));
            let line = match next {
                Some(line) if chunk.len() < CHUNK_LINES => line,
                next => {
                    if !chunk.is_empty()
                        && self.lines.send(std::mem::take(&mut chunk)).await.is_err()
                    {
                        return Ok(Stop::Finished);
                    }
                    match next {
                        Some(line) => line,
                        None => tokio::select! {
                            line = lines.next() => line.map(<[u8]>::to_vec),
                            _ = renewals.changed() => return Ok(Stop::Interrupted),
                            () = &mut gone => return Ok(Stop::Finished),
                        },
                    }
                }
            };
            let (line, end) = match line {
                Ok(line) => (line, None),
                Err(end) => (lines.rest().to_vec(), Some(end)),
            };
            if !(end.is_some() && line.is_empty()) {
                let (time, text) = split_time(&line);
                let time = time.or(self.position.time);
                if self.query.until.is_some_and(|until| time > Some(until)) {
                    let _ = self.lines.send(chunk).await;
                    return Ok(Stop::Finished);
                }
                if is_new(&mut repeated, time) {
                    chunk.push(LogLine {
                        source: self.source.clone(),
                        time,
                        text,
                    });
                    // An interruption can come before the end of the repeated
                    // lines, so only a new line moves the position.
                    if time != self.position.time {
                        self.position = Position { time, count: 0 };
                    }
                    self.position.count += 1;
                }
            }
            if let Some(end) = end {
                let _ = self.lines.send(chunk).await;
                return Ok(match end {
                    End::Complete => Stop::Complete,
                    End::Broken => Stop::Interrupted,
                });
            }
        }
    }
}

/// Returns whether a line follows the delivered lines.
fn is_new(repeated: &mut Position, time: Option<Timestamp>) -> bool {
    match time.cmp(&repeated.time) {
        _ if repeated.time.is_none() => true,
        Ordering::Less => false,
        Ordering::Equal if repeated.count > 0 => {
            repeated.count -= 1;
            false
        }
        _ => true,
    }
}

/// Splits the time that the API server adds to each line.
fn split_time(line: &[u8]) -> (Option<Timestamp>, String) {
    let line = String::from_utf8_lossy(line);
    let line = line.strip_suffix('\r').unwrap_or(&line);
    let (time, text) = line.split_once(' ').unwrap_or((line, ""));
    match time.parse() {
        Ok(time) => (Some(time), text.to_owned()),
        // The container runtime can add messages of its own.
        Err(_) => (None, line.to_owned()),
    }
}

/// The lines of one log that wait for the lines of the others.
struct Lane {
    receiver: mpsc::Receiver<Vec<LogLine>>,
    lines: VecDeque<LogLine>,
    /// The time from which the others do not wait for this log.
    quiet_at: Instant,
    is_open: bool,
}

impl Lane {
    fn new(receiver: mpsc::Receiver<Vec<LogLine>>) -> Self {
        Self {
            receiver,
            lines: VecDeque::new(),
            quiet_at: Instant::now() + OPEN_DELAY,
            is_open: true,
        }
    }

    fn add(&mut self, chunk: Option<Vec<LogLine>>) {
        match chunk {
            Some(chunk) => {
                self.lines.extend(chunk);
                self.quiet_at = Instant::now() + ORDER_DELAY;
            }
            None => self.is_open = false,
        }
    }

    fn time(&self) -> Option<Timestamp> {
        self.lines.front().and_then(|line| line.time)
    }
}

/// Merges the lines of all logs.
struct Merger<'a> {
    lanes: Vec<Lane>,
    /// `None` means that no more logs start.
    new_lanes: Option<mpsc::UnboundedReceiver<mpsc::Receiver<Vec<LogLine>>>>,
    failures: Option<mpsc::UnboundedReceiver<LogUpdate>>,
    output: &'a mpsc::Sender<LogUpdate>,
    /// The merged lines of the next update.
    batch: Vec<LogLine>,
    next_update: Instant,
}

impl Merger<'_> {
    /// Merges until all logs end, or until the app drops the stream.
    async fn run(mut self) {
        loop {
            self.merge();
            let is_finished =
                self.lanes.is_empty() && self.new_lanes.is_none() && self.failures.is_none();
            let is_due =
                self.batch.len() >= MOST_LINES || is_finished || Instant::now() >= self.next_update;
            if is_due && !self.batch.is_empty() {
                let lines = LogUpdate::Lines(std::mem::take(&mut self.batch));
                if self.output.send(lines).await.is_err() {
                    return;
                }
                self.next_update = Instant::now() + UPDATE_INTERVAL;
                continue;
            }
            if is_finished {
                return;
            }
            let wake = self.wake_time();
            let lanes = &mut self.lanes;
            tokio::select! {
                () = receive_chunk(lanes) => {}
                lane = receive(&mut self.new_lanes) => match lane {
                    Some(lane) => self.lanes.push(Lane::new(lane)),
                    None => self.new_lanes = None,
                },
                failure = receive(&mut self.failures) => match failure {
                    Some(failure) => if self.output.send(failure).await.is_err() {
                        return;
                    },
                    None => self.failures = None,
                },
                () = sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {}
            }
        }
    }

    /// Moves the lines with a known order into the batch.
    fn merge(&mut self) {
        while self.batch.len() < MOST_LINES {
            for lane in &mut self.lanes {
                while lane.is_open && lane.lines.is_empty() {
                    match lane.receiver.try_recv() {
                        Ok(chunk) => lane.add(Some(chunk)),
                        Err(mpsc::error::TryRecvError::Empty) => break,
                        Err(mpsc::error::TryRecvError::Disconnected) => lane.add(None),
                    }
                }
            }
            self.lanes
                .retain(|lane| lane.is_open || !lane.lines.is_empty());
            if self.waits_until().is_some_and(|time| time > Instant::now()) {
                return;
            }
            let mut heads = self.lanes.iter().enumerate();
            let mut first: Option<(Option<Timestamp>, usize)> = None;
            let mut second: Option<Option<Timestamp>> = None;
            for (index, lane) in heads.by_ref().filter(|(_, lane)| !lane.lines.is_empty()) {
                let time = lane.time();
                match first {
                    Some((earliest, _)) if time >= earliest => {
                        second = Some(second.map_or(time, |second| second.min(time)));
                    }
                    previous => {
                        second = previous.map(|(time, _)| time).or(second);
                        first = Some((time, index));
                    }
                }
            }
            let Some((_, index)) = first else {
                return;
            };
            let lane = &mut self.lanes[index];
            while self.batch.len() < MOST_LINES
                && second.is_none_or(|second| lane.time() <= second)
                && let Some(line) = lane.lines.pop_front()
            {
                self.batch.push(line);
            }
        }
    }

    /// Returns the time until which the present lines wait for the empty lanes.
    fn waits_until(&self) -> Option<Instant> {
        let empty = self.lanes.iter().filter(|lane| lane.lines.is_empty());
        empty.map(|lane| lane.quiet_at).max()
    }

    /// Returns the next time at which the merger has work.
    fn wake_time(&self) -> Option<Instant> {
        let update = (!self.batch.is_empty()).then_some(self.next_update);
        let has_lines = self.lanes.iter().any(|lane| !lane.lines.is_empty());
        let order = self.waits_until().filter(|_| has_lines);
        update.into_iter().chain(order).min()
    }
}

/// Waits for the next chunk of a lane without lines.
async fn receive_chunk(lanes: &mut [Lane]) {
    poll_fn(|context| {
        let mut result = Poll::Pending;
        for lane in lanes.iter_mut() {
            if lane.is_open
                && lane.lines.is_empty()
                && let Poll::Ready(chunk) = lane.receiver.poll_recv(context)
            {
                lane.add(chunk);
                result = Poll::Ready(());
            }
        }
        result
    })
    .await;
}

/// Waits for the next value. The future never ends without a receiver.
async fn receive<T>(receiver: &mut Option<mpsc::UnboundedReceiver<T>>) -> Option<T> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::testing::{FakeServer, next};

    #[test]
    fn a_second_interruption_repeats_no_line() {
        const LINES: [&str; 3] = [
            "2026-01-01T00:00:01.5Z first\n",
            "2026-01-01T00:00:01.5Z second\n",
            "2026-01-01T00:00:02.5Z third\n",
        ];
        let count = AtomicUsize::new(0);
        let server = FakeServer::start(move |request, mut answer| {
            if !request.path.ends_with("/log") {
                if !request.is_watch() {
                    let pod = json!({
                        "metadata": {"name": "a", "namespace": "shop", "uid": "1"},
                        "spec": {"containers": [{"name": "main"}]},
                        "status": {"containerStatuses": [{
                            "name": "main", "restartCount": 0, "state": {"running": {}},
                        }]},
                    });
                    let list = json!({"metadata": {"resourceVersion": "1"}, "items": [pod]});
                    return answer.json(200, &list);
                }
                answer.start();
                return answer.wait_for_close();
            }
            answer.start();
            // The end of the function breaks the connection.
            match count.fetch_add(1, Ordering::SeqCst) {
                0 => assert!(LINES[..2].iter().all(|line| answer.send(line))),
                1 => assert!(answer.send(LINES[0])),
                _ => {
                    assert!(LINES.iter().all(|line| answer.send(line)));
                    answer.wait_for_close();
                }
            }
        });
        let cluster = server.connect();
        let pod = ObjectRef::new(ResourceType::pods(), Some("shop"), "a");
        let query = LogQuery {
            is_following: true,
            ..LogQuery::default()
        };
        let mut updates = cluster.logs(&pod, &query);
        let mut texts = Vec::new();
        while texts.len() < LINES.len() {
            if let LogUpdate::Lines(lines) = next(&mut updates).unwrap() {
                texts.extend(lines.into_iter().map(|line| line.text));
            }
        }
        assert_eq!(texts, ["first", "second", "third"]);
        let requests = server.requests();
        let last = requests.last().unwrap();
        assert!(
            last.query.contains("sinceTime=2026-01-01T00%3A00%3A01.5Z"),
            "{}",
            last.query
        );
    }
}
