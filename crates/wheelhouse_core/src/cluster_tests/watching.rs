use std::time::{Duration, Instant};

use super::*;
use crate::{
    Collection, ColumnKind, Error, Keyed, Namespaces, Query, Row, Section, Update, Updates,
    WatchState,
    testing::{next, read_until},
};

fn config_maps() -> ResourceType {
    ResourceType::namespaced("", "v1", "ConfigMap", "configmaps")
}

fn names<T: Keyed>(collection: &Collection<T>) -> Vec<String> {
    let names = collection
        .items()
        .iter()
        .map(|item| item.key().name.clone());
    names.collect()
}

struct Watched {
    updates: Updates<Update<Row>>,
    table: Collection<Row>,
}

impl Watched {
    /// Follows the config maps that the test creates.
    fn new(test: &TestCluster, cluster: &Cluster) -> Self {
        let query =
            Query::namespace(&test.namespace).with_fields("metadata.name!=kube-root-ca.crt");
        let mut watched = Self {
            updates: cluster.watch_table(&config_maps(), &query),
            table: Collection::default(),
        };
        watched.wait("the first list", |table| table.state() == &WatchState::Live);
        watched
    }

    fn wait(&mut self, what: &str, check: impl FnMut(&Collection<Row>) -> bool) {
        read_until(&mut self.updates, &mut self.table, what, check);
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_table_has_the_columns_and_the_changes_of_kubectl() {
    let test = TestCluster::new("table");
    let cluster = test.connect();
    test.kubectl(&[
        "create",
        "deployment",
        "web",
        "--image=example.com/web:1",
        "--replicas=2",
    ]);
    let deployments = ResourceType::namespaced("apps", "v1", "Deployment", "deployments");
    let mut updates = cluster.watch_table(&deployments, &Query::namespace(&test.namespace));
    let mut table = Collection::default();
    read_until(&mut updates, &mut table, "the ready pods", |table| {
        table
            .items()
            .first()
            .is_some_and(|row| row.cells[1].to_string() == "2/2")
    });
    let titles: Vec<String> = table
        .columns()
        .iter()
        .map(|column| column.name.to_uppercase())
        .collect();
    let printed = test.kubectl(&["get", "deployments", "--output", "wide"]);
    let header: Vec<&str> = printed.lines().next().unwrap().split_whitespace().collect();
    assert_eq!(titles.join(" "), header.join(" "));
    assert_eq!(table.columns()[4].kind, ColumnKind::Age);
    assert!(table.items()[0].created_at.is_some());

    test.kubectl(&["scale", "deployment", "web", "--replicas=1"]);
    read_until(&mut updates, &mut table, "the lower scale", |table| {
        table.items()[0].cells[1].to_string() == "1/1"
    });
    test.kubectl(&["delete", "deployment", "web"]);
    read_until(&mut updates, &mut table, "the deletion", |table| {
        table.items().is_empty()
    });
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_watch_continues_after_its_connection_broke() {
    let test = TestCluster::new("cut");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    test.kubectl(&["create", "configmap", "first"]);
    let mut watched = Watched::new(&test, &cluster);
    assert_eq!(names(&watched.table), ["first"]);

    // Changes during the interruption are not lost.
    proxy.block(true);
    proxy.cut();
    watched.wait("the interruption", |table| {
        matches!(
            table.state(),
            WatchState::Interrupted(Error::Unreachable { .. })
        )
    });
    test.kubectl(&["create", "configmap", "second"]);
    test.kubectl(&["delete", "configmap", "first"]);
    proxy.block(false);
    watched.wait("the changes", |table| {
        names(table) == ["second"] && table.state() == &WatchState::Live
    });
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_watch_starts_again_after_the_history_is_gone() {
    let test = TestCluster::new("gone");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    for name in ["first", "second"] {
        test.kubectl(&["create", "configmap", name]);
    }
    let mut watched = Watched::new(&test, &cluster);
    proxy.block(true);
    proxy.cut();
    watched.wait("the interruption", |table| {
        matches!(table.state(), WatchState::Interrupted(_))
    });

    // The API server keeps some events in its memory. The list of many objects
    // replaces them.
    test.kubectl(&["delete", "configmap", "first"]);
    let many: String = (0..150)
        .map(|index| {
            format!("---\napiVersion: v1\nkind: ConfigMap\nmetadata: {{name: many-{index:03}}}\n")
        })
        .collect();
    for _ in 0..2 {
        test.apply(&many);
        test.kubectl(&["annotate", "configmap", "--all", "--overwrite", "step=1"]);
        test.kubectl(&["annotate", "configmap", "--all", "step-"]);
    }
    test.forget_history();
    proxy.block(false);
    watched.wait("the new list", |table| {
        table.state() == &WatchState::Live && table.items().len() == 151
    });
    assert_eq!(names(&watched.table)[150], "second");
    test.kubectl(&["delete", "configmap", "second"]);
    watched.wait("the next change", |table| table.items().len() == 150);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_watch_survives_a_sleep_of_the_computer() {
    let test = TestCluster::new("sleep");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    let mut watched = Watched::new(&test, &cluster);
    // After a sleep, the old connections are silent, but new ones work.
    proxy.freeze();
    test.kubectl(&["create", "configmap", "during-sleep"]);
    let start = Instant::now();
    cluster.reconnect();
    watched.wait("the change", |table| names(table) == ["during-sleep"]);
    assert!(start.elapsed() < Duration::from_secs(3));
    // Single requests do not use the old connections, either.
    let start = Instant::now();
    cluster.version(&Control::default()).unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_closed_view_closes_its_connections() {
    let test = TestCluster::new("close");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    let watches: Vec<Watched> = (0..5).map(|_| Watched::new(&test, &cluster)).collect();
    assert!(proxy.open().len() >= 5);
    drop(watches);
    // Two finished requests can keep a connection for the next request.
    eventually("the end of the watches", || {
        (proxy.open().len() <= 2).then_some(())
    });
    let threads = cluster.engine.threads.clone();
    drop(cluster);
    eventually("the end of the connections", || {
        proxy.open().is_empty().then_some(())
    });
    eventually("the end of the threads", || {
        (threads.load(Ordering::SeqCst) == 0).then_some(())
    });
}

#[test]
#[ignore = "needs a disposable cluster"]
fn finds_built_in_and_custom_types() {
    let test = TestCluster::new("types");
    let cluster = test.connect();
    let resources = cluster.resources(&Control::default()).unwrap();
    let find = |kind: &str| {
        let mut found = resources
            .iter()
            .filter(|resource| resource.resource.kind == kind);
        found.next().unwrap_or_else(|| panic!("{kind}"))
    };
    let deployment = find("Deployment");
    assert_eq!(deployment.section, Section::Workloads);
    assert_eq!(deployment.short_names, ["deploy"]);
    assert!(deployment.supports("watch"));
    assert!(deployment.subresources.contains(&"scale".to_owned()));
    // The disposable cluster installs these definitions for its simulation.
    assert_eq!(find("ClusterResourceUsage").section, Section::Custom);
    assert!(!find("ClusterResourceUsage").resource.is_namespaced);
    let printed = test.kubectl(&["api-resources", "--no-headers", "--output", "name"]);
    assert_eq!(resources.len(), printed.lines().count());

    // Every type works in the same way, including the types without a watch.
    for resource in resources
        .iter()
        .filter(|resource| resource.supports("list"))
    {
        let mut updates = cluster.watch_table(&resource.resource, &Query::default());
        let mut table = Collection::default();
        read_until(
            &mut updates,
            &mut table,
            &resource.resource.plural,
            |table| {
                assert!(
                    !matches!(table.state(), WatchState::Interrupted(_)),
                    "{:?}",
                    table.state()
                );
                table.state() == &WatchState::Live
            },
        );
        for row in table.items() {
            // `ipaddresses` has a cell without a column in Kubernetes 1.37.
            assert!(row.cells.len() >= table.columns().len());
            assert_eq!(row.key.namespace.is_some(), resource.resource.is_namespaced);
        }
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_query_selects_namespaces_and_labels() {
    let test = TestCluster::new("query");
    let cluster = test.connect();
    test.apply(
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a, labels: {tier: web, app: x}}\n---\n\
         apiVersion: v1\nkind: ConfigMap\nmetadata: {name: b, labels: {tier: db, app: x}}\n",
    );
    let query = Query {
        namespaces: Namespaces::Some(vec![test.namespace.clone(), "kube-system".to_owned()]),
        ..Query::default()
    };
    let list = |query: &Query| {
        let objects = cluster
            .objects(&config_maps(), query, &Control::default())
            .unwrap();
        let names = objects.iter().map(|object| object.name().to_owned());
        names.collect::<Vec<_>>()
    };
    assert_eq!(list(&query.clone().with_labels("app=x,tier!=db")), ["a"]);
    assert_eq!(list(&query.with_labels("app in (x)")), ["a", "b"]);
    let one = Query::object(&test.reference(config_maps(), "b"));
    assert_eq!(list(&one), ["b"]);
}

/// Returns the name, the ready containers, and the state of each pod.
fn describe(table: &Collection<Row>) -> Vec<String> {
    let rows = table.items().iter().map(|row| {
        let [ready, state] = [&row.cells[1], &row.cells[2]].map(ToString::to_string);
        format!("{} {ready} {state}", row.key.name)
    });
    rows.collect()
}

#[test]
#[ignore = "needs a disposable cluster"]
fn updates_of_10000_pods_merge() {
    const PODS: usize = 10_000;
    /// A safe distance from the rate limit of 10 updates in each second.
    const UPDATES_PER_SECOND: f64 = 11.0;
    const LONGEST_START: Duration = Duration::from_secs(300);

    let test = TestCluster::new("many");
    let cluster = test.connect();
    let query = Query::namespace(&test.namespace);
    let mut updates = cluster.watch_table(&ResourceType::pods(), &query);
    let mut table = Collection::default();
    read_until(&mut updates, &mut table, "the empty list", |table| {
        table.state() == &WatchState::Live
    });
    // The app does not read the updates of a view in the background.
    let mut unread = cluster.watch_table(&ResourceType::pods(), &query);

    let start = Instant::now();
    let replicas = format!("--replicas={PODS}");
    test.kubectl(&[
        "create",
        "deployment",
        "web",
        "--image=example.com/web:1",
        &replicas,
    ]);
    let (mut count, mut changes) = (0, 0);
    let is_complete = |table: &Collection<Row>| {
        let is_running = |row: &Arc<Row>| row.cells[2].to_string() == "Running";
        table.items().len() == PODS && table.items().iter().all(is_running)
    };
    while !is_complete(&table) {
        assert!(
            start.elapsed() < LONGEST_START,
            "{} pods",
            table.items().len()
        );
        let update = next(&mut updates).unwrap();
        assert_eq!(update.state, WatchState::Live);
        count += 1;
        changes += update.changed.len();
        table.apply(update);
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!("{count} updates with {changes} changes in {elapsed:.1} s");
    assert!(changes >= PODS);
    assert!(f64::from(count) <= elapsed * UPDATES_PER_SECOND);

    // All views have the same content as kubectl.
    let printed = test.kubectl(&["get", "pods", "--no-headers"]);
    let mut expected: Vec<String> = printed
        .lines()
        .map(|line| {
            let words: Vec<&str> = line.split_whitespace().take(3).collect();
            words.join(" ")
        })
        .collect();
    expected.sort();
    assert!(describe(&table) == expected);
    let mut late = Collection::default();
    late.apply(next(&mut unread).unwrap());
    assert!(describe(&late) == expected);

    let start = Instant::now();
    let mut updates = cluster.watch_table(&ResourceType::pods(), &query);
    let mut table = Collection::default();
    read_until(&mut updates, &mut table, "the complete list", |table| {
        table.state() == &WatchState::Live
    });
    println!(
        "the first list needs {:.1} s",
        start.elapsed().as_secs_f64()
    );
    assert!(describe(&table) == expected);
}
