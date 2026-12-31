//! The measured use of processors and memory, and its history.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use jiff::{SignedDuration, Timestamp};
use wheelhouse_core::{Amounts, Error, Measurement, ObjectKey};

/// The time that the history of an object covers.
pub const HISTORY_TIME: SignedDuration = SignedDuration::from_hours(1);
/// [`HISTORY_TIME`] on the clock of the app. The app then forgets an object without
/// measurements.
const FORGET_TIME: Duration = Duration::from_hours(1);
/// The number of samples of one object. The shortest interval of the settings, which is
/// 15 seconds, needs 240 samples for one hour.
const MAX_SAMPLES: usize = 240;
/// The number of samples of all objects of a cluster. They need about 5 MB of memory.
/// A cluster with more than about 400 pods and nodes has a shorter history.
const MAX_ALL_SAMPLES: usize = 100_000;
/// The longest time between two samples that a line connects. It is twice the longest
/// interval of the settings. A longer time means that the app did not measure.
const LONGEST_STEP: SignedDuration = SignedDuration::from_mins(10);
/// The time by which a measurement can be older than the previous one. Each replica of
/// the metrics server measures at its own time, about once a minute. A longer time means
/// that the clock of the server went back.
const REPLICA_DIFFERENCE: SignedDuration = SignedDuration::from_mins(2);

/// The latest measurements, and the earlier ones.
#[derive(Default)]
pub struct Usage {
    pub pods: HashMap<ObjectKey, Measurement>,
    pub nodes: HashMap<ObjectKey, Measurement>,
    /// The reason why there are no measurements of pods.
    pub pod_problem: Option<Error>,
    /// The reason why there are no measurements of nodes. Many people have no permission
    /// for them.
    pub node_problem: Option<Error>,
    history: History,
}

/// A measured use at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    at: Timestamp,
    used: Amounts,
}

struct Series {
    samples: VecDeque<Sample>,
    /// The time of the last measurement on the clock of the app.
    measured_at: Instant,
}

/// The samples by the pod or the node. The key of a node has no namespace.
#[derive(Default)]
struct History(HashMap<ObjectKey, Series>);

/// The history of an amount, ready for a drawing.
#[derive(Debug, PartialEq)]
pub struct Graph {
    /// The connected points. The time and the amount are between 0 and 1.
    pub lines: Vec<Vec<(f32, f32)>>,
    pub lowest: u64,
    pub highest: u64,
    pub latest: u64,
    /// The time between the first and the last sample.
    pub duration: SignedDuration,
}

impl Usage {
    /// Replaces the latest measurements, and adds them to the history.
    pub fn record(
        &mut self,
        pods: Result<Vec<Measurement>, Error>,
        nodes: Result<Vec<Measurement>, Error>,
        now: Instant,
    ) {
        let measurements = [&pods, &nodes].into_iter().flatten().flatten();
        self.history.record(measurements, now);
        let map = |measurements: Vec<Measurement>| {
            let measurements = measurements.into_iter();
            measurements
                .map(|measurement| (measurement.key.clone(), measurement))
                .collect()
        };
        self.pod_problem = pods.as_ref().err().cloned();
        self.node_problem = nodes.as_ref().err().cloned();
        self.pods = pods.map(map).unwrap_or_default();
        self.nodes = nodes.map(map).unwrap_or_default();
    }

    /// Removes the latest measurements. The history stays, because the user can return to
    /// the same objects.
    pub fn forget_latest(&mut self) {
        *self = Self {
            history: std::mem::take(&mut self.history),
            ..Self::default()
        };
    }

    /// Returns the use of a pod or a node since a time. An earlier object can have the same
    /// name.
    pub fn history(&self, key: &ObjectKey, since: Option<Timestamp>) -> Vec<(Timestamp, Amounts)> {
        let series = self.history.0.get(key);
        let samples = series.into_iter().flat_map(|series| &series.samples);
        samples
            .filter(|sample| since.is_none_or(|since| sample.at >= since))
            .map(|sample| (sample.at, sample.used))
            .collect()
    }
}

impl History {
    fn record<'a>(&mut self, measurements: impl Iterator<Item = &'a Measurement>, now: Instant) {
        for measurement in measurements {
            let at = measurement.measured_at.unwrap_or_else(Timestamp::now);
            let series = self
                .0
                .entry(measurement.key.clone())
                .or_insert_with(|| Series {
                    samples: VecDeque::new(),
                    measured_at: now,
                });
            series.measured_at = now;
            if let Some(last) = series.samples.back() {
                if last.at.duration_since(at) > REPLICA_DIFFERENCE {
                    // The earlier samples would hide the new ones until the clock reaches
                    // their times.
                    series.samples.clear();
                } else if last.at >= at {
                    // The server returns a measurement again until it has the next one.
                    continue;
                }
            }
            series.samples.push_back(Sample {
                at,
                used: measurement.total,
            });
            // Only the clock of the server decides, because the one of the Mac can differ.
            while series
                .samples
                .front()
                .is_some_and(|first| at.duration_since(first.at) > HISTORY_TIME)
            {
                series.samples.pop_front();
            }
        }
        self.0
            .retain(|_, series| now.duration_since(series.measured_at) < FORGET_TIME);
        let limit = MAX_SAMPLES.min(MAX_ALL_SAMPLES / self.0.len().max(1));
        for series in self.0.values_mut() {
            let surplus = series.samples.len().saturating_sub(limit);
            series.samples.drain(..surplus);
        }
    }
}

/// Prepares the drawing of an amount. Returns `None` for less than two values.
pub fn graph(
    history: &[(Timestamp, Amounts)],
    read: impl Fn(&Amounts) -> Option<u64>,
) -> Option<Graph> {
    let values: Vec<(Timestamp, u64)> = history
        .iter()
        .filter_map(|(at, used)| Some((*at, read(used)?)))
        .collect();
    let [(start, _), .., (end, latest)] = *values else {
        return None;
    };
    let amounts = || values.iter().map(|(_, amount)| *amount);
    let (lowest, highest) = (amounts().min()?, amounts().max()?);
    let duration = end.duration_since(start);
    let mut lines: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut previous = None;
    for (at, amount) in &values {
        let time = at.duration_since(start).as_secs_f32() / duration.as_secs_f32();
        // The graph starts at zero, so its height shows the real difference.
        let point = (time, *amount as f32 / highest.max(1) as f32);
        let is_connected =
            previous.is_some_and(|previous| at.duration_since(previous) <= LONGEST_STEP);
        match lines.last_mut() {
            Some(line) if is_connected => line.push(point),
            _ => lines.push(vec![point]),
        }
        previous = Some(*at);
    }
    Some(Graph {
        lines,
        lowest,
        highest,
        latest,
        duration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Timestamp = Timestamp::constant(1_800_000_000, 0);

    fn after(seconds: i64) -> Timestamp {
        START + SignedDuration::from_secs(seconds)
    }

    fn cpu(millis: u64) -> Amounts {
        Amounts {
            cpu_millis: Some(millis),
            memory_bytes: None,
        }
    }

    fn key(name: &str) -> ObjectKey {
        ObjectKey {
            namespace: Some("shop".to_owned()),
            name: name.to_owned(),
        }
    }

    fn measurement(name: &str, seconds: i64, millis: u64) -> Measurement {
        Measurement {
            key: key(name),
            measured_at: Some(after(seconds)),
            total: cpu(millis),
            containers: std::collections::BTreeMap::new(),
        }
    }

    fn times(usage: &Usage, name: &str) -> Vec<i64> {
        let history = usage.history(&key(name), None).into_iter();
        history
            .map(|(at, _)| at.duration_since(START).as_secs())
            .collect()
    }

    #[test]
    fn the_history_has_a_longest_time_and_a_largest_number() {
        let mut usage = Usage::default();
        let now = Instant::now();
        // The interval of the server is shorter than the ones of the settings.
        for number in 0..1_000 {
            let pods = vec![measurement("api", number * 10, 1)];
            usage.record(Ok(pods), Ok(Vec::new()), now);
        }
        let known = times(&usage, "api");
        assert_eq!((known.len(), known[MAX_SAMPLES - 1]), (MAX_SAMPLES, 9_990));

        for number in 0..100 {
            let pods = vec![measurement("web", number * 60, 1)];
            usage.record(Ok(pods), Ok(Vec::new()), now);
        }
        let known = times(&usage, "web");
        assert_eq!((known[0], known.len()), (99 * 60 - 3_600, 61));
    }

    #[test]
    fn many_objects_share_the_memory() {
        let mut usage = Usage::default();
        let now = Instant::now();
        let count = MAX_ALL_SAMPLES / 10;
        for time in 0..12 {
            let pods = (0..count).map(|pod| measurement(&format!("pod-{pod}"), time, 1));
            usage.record(Ok(pods.collect()), Ok(Vec::new()), now);
        }
        assert_eq!(times(&usage, "pod-7"), (2..12).collect::<Vec<_>>());
    }

    #[test]
    fn the_history_forgets_an_object_without_measurements() {
        let mut usage = Usage::default();
        let now = Instant::now();
        let pods = vec![measurement("old", 0, 1), measurement("api", 0, 1)];
        usage.record(Ok(pods), Ok(Vec::new()), now);
        // A failure and a new selection of namespaces keep the history.
        usage.record(Err(Error::NoMetrics), Err(Error::NoMetrics), now);
        assert_eq!(usage.pod_problem, Some(Error::NoMetrics));
        assert!(usage.pods.is_empty());
        usage.forget_latest();
        assert_eq!(usage.pod_problem, None);
        assert_eq!(times(&usage, "old"), [0]);
        let pods = vec![measurement("api", 30, 1)];
        usage.record(Ok(pods), Ok(Vec::new()), now + FORGET_TIME);
        assert_eq!(times(&usage, "old"), [0_i64; 0]);
        assert_eq!(times(&usage, "api"), [0, 30]);
    }

    #[test]
    fn a_repeated_measurement_and_an_earlier_object_do_not_count() {
        let mut usage = Usage::default();
        for seconds in [0, 15, 15, 30, 20] {
            let pods = vec![measurement("db-0", seconds, 1)];
            usage.record(Ok(pods), Ok(Vec::new()), Instant::now());
        }
        assert_eq!(times(&usage, "db-0"), [0, 15, 30]);
        // The set created the pod again with the same name.
        let history = usage.history(&key("db-0"), Some(after(10)));
        assert_eq!(history, [(after(15), cpu(1)), (after(30), cpu(1))]);
    }

    #[test]
    fn a_clock_that_goes_back_starts_the_history_again() {
        let mut usage = Usage::default();
        for (seconds, expected) in [
            (0, vec![0]),
            (3_600, vec![0, 3_600]),
            // Two replicas of the metrics server measure at different times.
            (3_600 - 60, vec![0, 3_600]),
            (600, vec![600]),
            (630, vec![600, 630]),
        ] {
            let pods = vec![measurement("api", seconds, 1)];
            usage.record(Ok(pods), Ok(Vec::new()), Instant::now());
            assert_eq!(times(&usage, "api"), expected);
        }
    }

    #[test]
    fn a_graph_starts_at_zero_and_has_gaps() {
        let read = |used: &Amounts| used.cpu_millis;
        let history = [(after(0), cpu(100)), (after(200), cpu(50))];
        assert_eq!(graph(&history[..1], read), None);
        assert_eq!(graph(&history, |used| used.memory_bytes), None);
        let expected = Graph {
            lines: vec![vec![(0., 1.), (1., 0.5)]],
            lowest: 50,
            highest: 100,
            latest: 50,
            duration: SignedDuration::from_secs(200),
        };
        assert_eq!(graph(&history, read), Some(expected));

        // The Mac slept, so nobody knows the use in the meantime.
        let history = [
            history[0],
            history[1],
            (after(1_800), cpu(0)),
            (after(2_000), cpu(0)),
        ];
        let graph = graph(&history, read).unwrap();
        assert_eq!(
            graph.lines,
            [vec![(0., 1.), (0.1, 0.5)], vec![(0.9, 0.), (1., 0.)]]
        );

        // A pod without any load has a line at the bottom.
        let idle = [(after(0), cpu(0)), (after(30), cpu(0))];
        let graph = super::graph(&idle, read).unwrap();
        assert_eq!(graph.lines, [vec![(0., 0.), (1., 0.)]]);
    }
}
