//! Runs the network tasks of one cluster on hidden threads.

use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use tokio::{
    runtime::{Builder, Runtime},
    task::AbortHandle,
    time::{MissedTickBehavior, interval},
};

use crate::{Context, Control, Error, ShellEnvironment, connection::Connection};

/// The threads of one cluster. Most tasks only wait for the network.
const WORKER_THREADS: usize = 2;
/// The time between two checks for the end of a system sleep.
const WAKE_CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// The difference between the two clocks that means a sleep.
const SHORTEST_SLEEP: Duration = Duration::from_secs(10);

/// The threads and the connection of one cluster. The threads end after the
/// last owner drops the value. A task must not own it.
pub(crate) struct Engine {
    runtime: Option<Runtime>,
    pub connection: Arc<Connection>,
    /// The number of running threads.
    #[cfg(test)]
    pub threads: Arc<std::sync::atomic::AtomicUsize>,
}

impl Engine {
    pub fn start(
        context: &Context,
        environment: &ShellEnvironment,
        is_protected: bool,
    ) -> Result<Arc<Self>, Error> {
        let mut builder = Builder::new_multi_thread();
        builder
            .worker_threads(WORKER_THREADS)
            .thread_name("wheelhouse-net")
            .enable_all();
        #[cfg(test)]
        let threads = count_threads(&mut builder);
        let runtime = builder.build()?;
        let connection = runtime.block_on(Connection::new(context, environment, is_protected))?;
        let connection = Arc::new(connection);
        runtime.spawn(renew_after_sleep(connection.clone()));
        Ok(Arc::new(Self {
            runtime: Some(runtime),
            connection,
            #[cfg(test)]
            threads,
        }))
    }

    /// Runs `work`, and blocks the calling thread until it ends.
    pub fn run<T>(
        &self,
        control: &Control,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        self.runtime().block_on(control.limit(work))
    }

    /// Runs `work` that handles a cancellation itself, and blocks the calling thread until
    /// it ends.
    pub fn finish<T>(&self, work: impl Future<Output = T>) -> T {
        self.runtime().block_on(work)
    }

    /// Runs `work` until it ends, or until the caller drops the session.
    pub fn session(self: &Arc<Self>, work: impl Future<Output = ()> + Send + 'static) -> Session {
        Session {
            task: self.runtime().spawn(work).abort_handle(),
            _engine: self.clone(),
        }
    }

    /// Returns the number of tasks that did not end.
    #[cfg(test)]
    pub fn task_count(&self) -> usize {
        self.runtime().metrics().num_alive_tasks()
    }

    fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("only the destructor takes it")
    }
}

#[cfg(test)]
fn count_threads(builder: &mut Builder) -> Arc<std::sync::atomic::AtomicUsize> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = Arc::new(AtomicUsize::new(0));
    let (started, stopped) = (threads.clone(), threads.clone());
    builder
        .on_thread_start(move || {
            started.fetch_add(1, Ordering::SeqCst);
        })
        .on_thread_stop(move || {
            stopped.fetch_sub(1, Ordering::SeqCst);
        });
    threads
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // The owner can be the main thread, which must not wait.
            runtime.shutdown_background();
        }
    }
}

/// A running task. The task ends when the caller drops the value.
pub(crate) struct Session {
    task: AbortHandle,
    _engine: Arc<Engine>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts all streams again after the computer slept, because the connections
/// are dead then.
async fn renew_after_sleep(connection: Arc<Connection>) {
    let mut ticks = interval(WAKE_CHECK_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut clocks = Clocks::new(SystemTime::now(), Instant::now());
    loop {
        ticks.tick().await;
        if clocks.slept(SystemTime::now(), Instant::now()) {
            log::info!("The computer slept, so all connections start again");
            connection.renew();
        }
    }
}

/// Compares the clock of the day with the clock of the processor. On macOS, the
/// second one stops during a sleep.
struct Clocks {
    day: SystemTime,
    processor: Instant,
}

impl Clocks {
    fn new(day: SystemTime, processor: Instant) -> Self {
        Self { day, processor }
    }

    /// Returns whether the computer slept since the last call.
    fn slept(&mut self, day: SystemTime, processor: Instant) -> bool {
        let last = std::mem::replace(self, Self::new(day, processor));
        // The user can set the clock back.
        let passed = day.duration_since(last.day).unwrap_or_default();
        passed > processor.duration_since(last.processor) + SHORTEST_SLEEP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_stops_only_one_clock() {
        let (day, processor) = (SystemTime::now(), Instant::now());
        let after = |day_seconds, processor_seconds| {
            Clocks::new(day, processor).slept(
                day + Duration::from_secs(day_seconds),
                processor + Duration::from_secs(processor_seconds),
            )
        };
        assert!(!after(5, 5));
        // A busy computer runs the check late, but both clocks continue.
        assert!(!after(60, 60));
        assert!(!after(15, 5));
        assert!(after(3600, 5));
        // The user set the clock back.
        let earlier = day - Duration::from_secs(3600);
        assert!(!Clocks::new(day, processor).slept(earlier, processor));
    }
}
