//! Measures the speed of the crate with 10,000 pods.
//!
//! ```sh
//! cargo run --release --package wheelhouse_core --example measure -- KUBECONFIG
//! ```
//!
//! The program creates and deletes a namespace, so it accepts only the disposable
//! cluster of `script/test-cluster`.

use std::{
    env, fmt, fs,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use futures_executor::block_on_stream;
use wheelhouse_core::{
    Change, Cluster, Collection, Content, Control, Keyed, KubeconfigSource, LogQuery, LogUpdate,
    Object, ObjectRef, Propagation, Query, ResourceType, ShellEnvironment, Update, Updates,
    WatchState,
};

/// The only place where a disposable cluster can run.
const LOCAL_SERVER: &str = "https://127.0.0.1:";
const NAMESPACE: &str = "wheelhouse-measure";
const PODS: usize = 10_000;
const LOG_LINES: usize = 500_000;
/// The number of measurements behind each median.
const ROUNDS: usize = 5;
/// The time between two changes. It is longer than the time between two updates.
const PAUSE: Duration = Duration::from_millis(200);

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [kubeconfig] = arguments.as_slice() else {
        panic!("usage: measure KUBECONFIG");
    };
    let contexts = KubeconfigSource::file(kubeconfig).contexts().unwrap();
    let context = &contexts[0];
    assert!(
        context.server.starts_with(LOCAL_SERVER) && context.program.is_none(),
        "{} is not a disposable cluster",
        context.server
    );
    let environment = ShellEnvironment {
        search_path: "/usr/bin:/bin".into(),
        kubeconfig: None,
        home: None,
    };
    let control = Control::default();
    report("connect", || {
        Cluster::connect(context, &environment, false, &control).unwrap()
    });
    let cluster = Cluster::connect(context, &environment, false, &control).unwrap();
    let types = report("find all types", || cluster.resources(&control).unwrap());
    println!("{:<34} {}", "types", types.len());

    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("log");
    let lines = (0..LOG_LINES).map(|line| {
        format!(
            "2026-01-01T{:02}:{:02}:{:02}.5Z stdout F GET /items/{line} 200 0.012 s\n",
            line / 3600 % 24,
            line / 60 % 60,
            line % 60
        )
    });
    fs::write(&log, lines.collect::<String>()).unwrap();
    let memory = resident_mebibytes();
    create_objects(&cluster, &log.display().to_string());

    let pods = ResourceType::pods();
    let query = Query::namespace(NAMESPACE);
    let start = Instant::now();
    let (mut updates, mut table) = open(cluster.watch_table(&pods, &query));
    let (mut count, mut longest) = (0, Duration::ZERO);
    let is_running = |cell: &dyn fmt::Display| cell.to_string() == "Running";
    while table.items().len() < PODS || !table.items().iter().all(|row| is_running(&row.cells[2])) {
        let update = updates.next().unwrap();
        let begin = Instant::now();
        table.apply(update);
        longest = longest.max(begin.elapsed());
        count += 1;
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "{:<34} {elapsed:.1} s, {count} updates",
        "start of 10,000 pods"
    );
    println!("{:<34} {longest:.1?}", "longest Collection::apply");
    println!(
        "{:<34} {} MiB",
        "memory of one table",
        resident_mebibytes() - memory
    );

    report("first rows of 10,000 pods", || {
        let mut updates = block_on_stream(cluster.watch_table(&pods, &query));
        updates.find(|update| !update.changed.is_empty())
    });
    report("table of 10,000 pods", || {
        open(cluster.watch_table(&pods, &query))
    });
    report("objects of 10,000 pods", || {
        open(cluster.watch_objects(&pods, &query))
    });
    report("filter 10,000 rows by name", || {
        table.matching("web 1").len()
    });
    drop(updates);

    measure_change(&cluster);
    let logs = LogQuery::default();
    let pod = ObjectRef::new(pods, Some(NAMESPACE), "logs");
    let lines = report("log with 500,000 lines", || {
        let updates = block_on_stream(cluster.logs(&pod, &logs));
        let counts = updates.map(|update| match update {
            LogUpdate::Lines(lines) => lines.len(),
            LogUpdate::Failed { error, .. } => panic!("{error}"),
        });
        counts.sum::<usize>()
    });
    assert_eq!(lines, LOG_LINES);
    println!("{:<34} {} MiB", "memory at the end", resident_mebibytes());

    let namespaces = ResourceType::cluster_wide("", "v1", "Namespace", "namespaces");
    let change = Change::Delete {
        object: ObjectRef::new(namespaces, None, NAMESPACE),
        propagation: Propagation::Background,
        grace_seconds: None,
    };
    perform(&cluster, &change);
}

fn perform(cluster: &Cluster, change: &Change) {
    let control = Control::default();
    let reviewed = cluster.preview(change, &control).unwrap();
    cluster.perform(&reviewed, &control).unwrap();
}

fn apply(cluster: &Cluster, manifest: &str) {
    let change = Change::Apply {
        objects: Object::parse_manifest(manifest).unwrap(),
        replaces_deleted: false,
        is_forced: false,
    };
    perform(cluster, &change);
}

/// Prints the median time of a function, and returns its last result.
fn report<T>(name: &str, mut run: impl FnMut() -> T) -> T {
    let mut times = Vec::new();
    loop {
        let start = Instant::now();
        let result = run();
        times.push(start.elapsed());
        if times.len() == ROUNDS {
            print_median(name, times);
            return result;
        }
    }
}

fn print_median(name: &str, mut times: Vec<Duration>) {
    times.sort();
    println!("{name:<34} {:.1?}", times[times.len() / 2]);
}

fn create_objects(cluster: &Cluster, log: &str) {
    // The preview of the other objects needs the namespace.
    apply(
        cluster,
        &format!("apiVersion: v1\nkind: Namespace\nmetadata: {{name: {NAMESPACE}}}\n"),
    );
    let manifest = format!(
        "
apiVersion: kwok.x-k8s.io/v1alpha1
kind: Logs
metadata: {{name: logs, namespace: {NAMESPACE}}}
spec: {{logs: [{{logsFile: '{log}'}}]}}
---
apiVersion: v1
kind: Pod
metadata: {{name: logs, namespace: {NAMESPACE}}}
spec: {{containers: [{{name: main, image: example.com/web}}]}}
---
apiVersion: v1
kind: ConfigMap
metadata: {{name: settings, namespace: {NAMESPACE}}}
---
apiVersion: apps/v1
kind: Deployment
metadata: {{name: web, namespace: {NAMESPACE}}}
spec:
  replicas: {PODS}
  selector: {{matchLabels: {{app: web}}}}
  template:
    metadata: {{labels: {{app: web}}}}
    spec: {{containers: [{{name: main, image: example.com/web}}]}}
"
    );
    apply(cluster, &manifest);
}

type Reader<T> = futures_executor::BlockingStream<Updates<Update<T>>>;

/// Reads a watch until all objects are present.
fn open<T: Keyed>(updates: Updates<Update<T>>) -> (Reader<T>, Collection<T>) {
    let mut updates = block_on_stream(updates);
    let mut collection = Collection::default();
    while collection.state() != &WatchState::Live {
        collection.apply(updates.next().unwrap());
    }
    (updates, collection)
}

/// Measures the time between a change and its arrival in a watch.
fn measure_change(cluster: &Cluster) {
    let resource = ResourceType::namespaced("", "v1", "ConfigMap", "configmaps");
    let object = ObjectRef::new(resource.clone(), Some(NAMESPACE), "settings");
    let mut updates = open(cluster.watch_objects(&resource, &Query::object(&object))).0;
    let times = (0..ROUNDS).map(|value| {
        // The crate delivers a change at once if no other change came before it.
        thread::sleep(PAUSE);
        let change = Change::SetKey {
            object: object.clone(),
            key: "value".to_owned(),
            value: Content::from(value.to_string().into_bytes()),
        };
        let control = Control::default();
        let reviewed = cluster.preview(&change, &control).unwrap();
        let start = Instant::now();
        cluster.perform(&reviewed, &control).unwrap();
        updates.next().unwrap();
        start.elapsed()
    });
    print_median("change until its update", times.collect());
}

/// Returns the memory of this process.
fn resident_mebibytes() -> u64 {
    let process = std::process::id().to_string();
    let output = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &process])
        .output()
        .unwrap();
    let kibibytes: u64 = String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kibibytes / 1024
}
