use serde_json::json;

use super::*;
use crate::{
    Action, Amounts, Change, Content, Error, Namespaces, NodeUsage, Object, PodUsage, Query,
    ReleaseStore, ReleaseUpgrade, Releases,
    testing::{log_messages, write_context},
};

/// Connects with the token of an account that can only read pods.
fn connect_reader(test: &TestCluster) -> Cluster {
    test.kubectl(&["create", "serviceaccount", "reader"]);
    test.kubectl(&[
        "create",
        "role",
        "reader",
        "--verb=get,list,watch",
        "--resource=pods",
    ]);
    let account = format!("--serviceaccount={}:reader", test.namespace);
    test.kubectl(&["create", "rolebinding", "reader", "--role=reader", &account]);
    let token = test.kubectl(&["create", "token", "reader"]);
    let context = write_context(
        test.folder.path(),
        &test.context.server,
        &json!({"token": token.trim()}),
    );
    // The server has a certificate of its own authority.
    let path = &context.source.paths()[0];
    let mut config: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    config["clusters"][0]["cluster"]["insecure-skip-tls-verify"] = true.into();
    fs::write(path, config.to_string()).unwrap();
    let cluster = test.connect_through(&context);
    let debug = format!("{cluster:?} {context:?}");
    assert!(!debug.contains(token.trim()), "{debug}");
    cluster
}

#[test]
#[ignore = "needs a disposable cluster"]
fn the_permissions_agree_with_the_api_server() {
    let test = TestCluster::new("access");
    let control = Control::default();
    let cluster = connect_reader(&test);
    let permissions = cluster.permissions(&test.namespace, &control).unwrap();
    assert!(permissions.is_complete);
    let list = Action::new("list", ResourceType::pods());
    let delete = Action::new("delete", ResourceType::pods());
    let read_log = Action::new("get", ResourceType::pods()).on("log");
    for (action, expected) in [(&list, true), (&delete, false), (&read_log, false)] {
        assert_eq!(permissions.allow(action), Some(expected), "{action:?}");
        let answer = cluster.is_allowed(Some(&test.namespace), action, &control);
        assert_eq!(answer, Ok(expected), "{action:?}");
    }
    assert_eq!(cluster.is_allowed(None, &list, &control), Ok(false));

    let error = cluster
        .objects(&ResourceType::secrets(), &Query::default(), &control)
        .unwrap_err();
    assert!(matches!(&error, Error::Forbidden(message) if message.contains("secrets")));
    let admin = test.connect();
    let permissions = admin.permissions(&test.namespace, &control).unwrap();
    assert_eq!(permissions.allow(&delete), Some(true));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn an_unknown_certificate_is_an_error() {
    let test = TestCluster::new("certificate");
    let context = write_context(test.folder.path(), &test.context.server, &json!({}));
    let result = Cluster::connect(&context, &test.environment(), false, &Control::default());
    let error = result.unwrap_err();
    assert!(matches!(error, Error::Certificate { .. }), "{error:?}");
}

#[test]
#[ignore = "needs a disposable cluster"]
fn no_output_contains_a_secret_value() {
    log_messages();
    let test = TestCluster::new("secret");
    let cluster = test.connect();
    let control = Control::default();
    test.kubectl(&[
        "create",
        "secret",
        "generic",
        "login",
        "--from-literal=password=hunter2",
    ]);
    let secret = test.reference(ResourceType::secrets(), "login");
    let object = cluster.object(&secret, &control).unwrap();
    assert_eq!(object.values()["password"].as_text(), Some("hunter2"));
    let set = |key: &str| Change::SetKey {
        object: secret.clone(),
        key: key.to_owned(),
        value: Content::from(b"correcthorse".to_vec()),
    };
    let changed = try_perform(&cluster, &set("password")).unwrap();
    let error = try_perform(&cluster, &set("not valid")).unwrap_err();
    let yaml = object.yaml().replace("aHVudGVyMg==", "'!!'");
    let edit = Change::Edit {
        object: secret.clone(),
        original: cluster.object(&secret, &control).unwrap(),
        edited: Object::parse_manifest(&yaml).unwrap().remove(0),
    };
    let invalid = try_perform(&cluster, &edit).unwrap_err();
    let mut watched = cluster.watch_objects(&ResourceType::secrets(), &Query::object(&secret));
    let update = crate::testing::next(&mut watched).unwrap();
    let mut output = format!(
        "{object:?} {changed:?} {error:?} {error} {edit:?} {invalid:?} {invalid} {update:?}"
    );
    output += &log_messages();
    for value in ["hunter2", "aHVudGVyMg", "correcthorse", "Y29ycmVjdGhvcnNl"] {
        assert!(!output.contains(value), "{value} in {output}");
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn compares_the_usage_with_the_settings() {
    let test = TestCluster::new("usage");
    let cluster = test.connect();
    let control = Control::default();
    test.apply(
        "apiVersion: v1\nkind: Pod\nmetadata:\n  name: a\n  annotations: \
         {kwok.x-k8s.io/usage-cpu: 50m, kwok.x-k8s.io/usage-memory: 32Mi}\nspec:\n  \
         containers:\n  - {name: main, image: a, resources: \
         {requests: {cpu: 100m, memory: 64Mi}, limits: {memory: 1Gi}}}\n",
    );
    let query = Query::namespace(&test.namespace);
    // metrics-server needs two measurements for the first value.
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    let measurement = loop {
        let pods = cluster.measure_pods(&query, &control).unwrap();
        if let Some(pod) = pods.into_iter().next() {
            break pod;
        }
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_secs(1));
    };
    let pod = test.reference(ResourceType::pods(), "a");
    let pod = cluster.object(&pod, &control).unwrap();
    let usage = PodUsage::new(&pod, Some(&measurement));
    let used = usage.used.unwrap();
    assert_eq!(used.memory_bytes, Some(32 << 20));
    assert!((45..=55).contains(&used.cpu_millis.unwrap()), "{used:?}");
    assert_eq!(usage.containers[0].used, usage.used);
    assert_eq!(
        usage.requests,
        Amounts {
            cpu_millis: Some(100),
            memory_bytes: Some(64 << 20)
        }
    );
    assert_eq!(usage.limits.cpu_millis, None);

    let nodes = cluster.measure_nodes(&control).unwrap();
    let node = ObjectRef::new(ResourceType::nodes(), None, "node-1");
    let node = cluster.object(&node, &control).unwrap();
    let measurement = nodes.iter().find(|usage| usage.key == *node.key());
    let usage = NodeUsage::new(&node, [&pod], measurement);
    assert_eq!((usage.pods, usage.requests.cpu_millis), (1, Some(100)));
    assert_eq!(usage.capacity.cpu_millis, Some(32_000));
    assert!(usage.used.is_some());
}

/// Creates a chart with one config map, and returns its folder.
fn write_chart(test: &TestCluster) -> String {
    let chart = test.folder.path().join("chart");
    fs::create_dir_all(chart.join("templates")).unwrap();
    let write = |name: &str, text: &str| fs::write(chart.join(name), text).unwrap();
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: shop\nversion: 1.2.3\nappVersion: '4.5'\n",
    );
    write("values.yaml", "replicas: 1\n");
    write("templates/NOTES.txt", "Welcome to the shop\n");
    write(
        "templates/map.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: settings}\n\
         data: {replicas: \"{{ .Values.replicas }}\"}\n",
    );
    chart.to_str().unwrap().to_owned()
}

/// Runs `helm` as a user does in a terminal.
fn run_helm(test: &TestCluster, store: ReleaseStore, arguments: &[&str]) {
    let output = Command::new(test.tools.join("helm"))
        .args(arguments)
        .args(["--namespace", &test.namespace, "--kubeconfig"])
        .arg(&test.context.source.paths()[0])
        .env("HOME", test.folder.path())
        .env("HELM_DRIVER", store.driver())
        .env_remove("KUBECONFIG")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
#[ignore = "needs a disposable cluster"]
fn changes_a_release_in_config_maps() {
    let test = TestCluster::new("helm-config-maps");
    let chart = write_chart(&test);
    let helm = |arguments: &[&str]| run_helm(&test, ReleaseStore::ConfigMaps, arguments);
    helm(&["install", "demo", &chart, "--set", "replicas=2"]);
    helm(&["upgrade", "demo", &chart, "--set", "replicas=3"]);

    let (cluster, control) = (test.connect(), Control::default());
    let namespaces = Namespaces::Some(vec![test.namespace.clone()]);
    let releases = || cluster.releases(&namespaces, &control).unwrap().releases;
    let release = &releases()[0];
    assert_eq!(release.store, ReleaseStore::ConfigMaps);
    assert_eq!((release.revision, &*release.status), (2, "deployed"));
    let history = cluster.release_history(release, &control).unwrap();
    let content = cluster.release_content(&history[1], &control).unwrap();
    assert_eq!(content.values, "replicas: 2\n");
    cluster
        .roll_back_release(&history[1], None, &control)
        .unwrap();
    let settings = test.get("configmap/settings");
    assert_eq!(settings["data"]["replicas"], "2");
    cluster
        .uninstall_release(&releases()[0], None, &control)
        .unwrap();
    assert_eq!(releases(), []);
    assert!(test.try_kubectl(&["get", "configmap", "settings"]).is_err());
}

#[test]
#[ignore = "needs a disposable cluster"]
fn an_upgrade_changes_the_values_and_the_version() {
    for store in [ReleaseStore::Secrets, ReleaseStore::ConfigMaps] {
        let test = TestCluster::new(&format!("helm-upgrade-{}", store.driver()));
        let chart = write_chart(&test);
        run_helm(&test, store, &["install", "demo", &chart, "--set", "a=1"]);
        let (cluster, control) = (test.connect(), Control::default());
        let namespaces = Namespaces::Some(vec![test.namespace.clone()]);
        let release = || {
            let releases = cluster.releases(&namespaces, &control).unwrap().releases;
            releases.into_iter().next().unwrap()
        };
        let metadata = "apiVersion: v2\nname: shop\nversion: 1.3.0\n";
        fs::write(test.folder.path().join("chart/Chart.yaml"), metadata).unwrap();
        fs::write(
            test.folder.path().join("chart/templates/hook.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: before\n  \
             annotations: {helm.sh/hook: pre-upgrade}\n",
        )
        .unwrap();
        let mut upgrade = ReleaseUpgrade {
            release: release(),
            location: chart.parse().unwrap(),
            version: None,
            values: "replicas: 5\n".to_owned(),
        };
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        assert_eq!(reviewed.before.release, upgrade.release);
        assert_eq!(reviewed.before.values, "a: 1\n");
        assert_eq!(reviewed.after.values, "replicas: 5\n");
        assert_eq!(reviewed.after.release.chart_version, "1.3.0");
        assert!(reviewed.after.manifest.contains("replicas: \"5\""));
        assert!(!reviewed.after.manifest.contains("before"));
        assert_eq!(reviewed.hooks, ["ConfigMap/before"]);
        // The review did not change the release.
        assert_eq!(release(), upgrade.release);
        cluster.upgrade_release(&reviewed, None, &control).unwrap();
        let settings = test.get("configmap/settings");
        assert_eq!(settings["data"]["replicas"], "5");
        let present = release();
        assert_eq!((present.revision, present.store), (2, store));
        let content = cluster.release_content(&present, &control).unwrap();
        // The earlier values do not stay.
        assert_eq!(content.values, "replicas: 5\n");
        assert_eq!(content.manifest, reviewed.after.manifest);

        // The review belongs to the revision 1.
        let error = cluster.upgrade_release(&reviewed, None, &control);
        assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
        // Empty values select the defaults of the chart.
        upgrade.values = String::new();
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        assert_eq!(reviewed.before.release, present);
        assert!(reviewed.after.manifest.contains("replicas: \"1\""));
        upgrade.values = "a: [".to_owned();
        let error = cluster.preview_upgrade(&upgrade, &control);
        assert!(matches!(error, Err(Error::Command { .. })), "{error:?}");
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn reads_and_changes_helm_releases() {
    let test = TestCluster::new("helm");
    let chart = write_chart(&test);
    let helm = |arguments: &[&str]| run_helm(&test, ReleaseStore::Secrets, arguments);
    let chart_path = &*chart;
    helm(&["install", "demo", chart_path, "--set", "replicas=2"]);
    helm(&[
        "upgrade",
        "demo",
        chart_path,
        "--set",
        "replicas=3",
        "--description",
        "more",
    ]);
    helm(&[
        "install",
        "other",
        chart_path,
        "--set",
        "replicas=4",
        "--dry-run=client",
    ]);

    let cluster = test.connect();
    let control = Control::default();
    let namespaces = Namespaces::Some(vec![test.namespace.clone()]);
    let releases = cluster.releases(&namespaces, &control).unwrap().releases;
    assert_eq!(releases.len(), 1);
    let release = &releases[0];
    assert_eq!((release.revision, &*release.status), (2, "deployed"));
    assert_eq!((&*release.chart, &*release.description), ("shop", "more"));
    assert_eq!(release.app_version.as_deref(), Some("4.5"));
    let history = cluster.release_history(release, &control).unwrap();
    let states: Vec<_> = history.iter().map(|release| &*release.status).collect();
    assert_eq!(states, ["deployed", "superseded"]);
    let content = cluster.release_content(&history[1], &control).unwrap();
    assert_eq!(content.values, "replicas: 2\n");
    assert_eq!(content.chart_values, "replicas: 1\n");
    assert!(
        content.manifest.contains("replicas: \"2\""),
        "{}",
        content.manifest
    );
    assert_eq!(content.notes.trim(), "Welcome to the shop");
    assert!(!format!("{content:?}").contains("Welcome"));

    // The commands need the program and an unprotected context.
    assert!(cluster.has_helm());
    let settings = || test.get("configmap/settings")["data"]["replicas"].clone();
    cluster.set_protected(true);
    let protected = Err(Error::Protected(test.context.name.clone()));
    assert_eq!(
        cluster.roll_back_release(&history[1], None, &control),
        protected
    );
    assert_eq!(
        cluster.uninstall_release(release, None, &control),
        protected
    );
    assert_eq!(settings(), "3");
    cluster.set_protected(false);
    cluster
        .roll_back_release(&history[1], None, &control)
        .unwrap();
    assert_eq!(settings(), "2");
    let missing = crate::Release {
        revision: 99,
        ..release.clone()
    };
    let error = cluster
        .roll_back_release(&missing, None, &control)
        .unwrap_err();
    assert!(matches!(&error, Error::Outdated(_)), "{error}");

    // Somebody installs the release again after the review.
    let old = &cluster.releases(&namespaces, &control).unwrap().releases[0];
    helm(&["uninstall", "demo"]);
    for replicas in ["replicas=5", "replicas=6", "replicas=7"] {
        helm(&[
            "upgrade",
            "demo",
            chart_path,
            "--install",
            "--set",
            replicas,
        ]);
    }
    for error in [
        cluster.roll_back_release(&history[1], None, &control),
        cluster.uninstall_release(old, None, &control),
    ] {
        assert!(matches!(&error, Err(Error::Outdated(_))), "{error:?}");
    }
    assert_eq!(settings(), "7");

    // A secret with the content of another release does not hide the others.
    let secret = test.get("secret/sh.helm.release.v1.demo.v3");
    test.apply(&format!(
        "apiVersion: v1\nkind: Secret\ntype: helm.sh/release.v1\n\
         metadata:\n  name: sh.helm.release.v1.forged.v1\n  \
         labels: {{owner: helm, name: forged, version: '1', status: deployed}}\n\
         data: {{release: {}}}\n",
        secret["data"]["release"].as_str().unwrap()
    ));
    let releases = cluster.releases(&namespaces, &control).unwrap().releases;
    let states = releases
        .iter()
        .map(|release| (&*release.name, &*release.status));
    assert_eq!(
        states.collect::<Vec<_>>(),
        [("demo", "deployed"), ("forged", "unreadable")]
    );
    let forged = &releases[1];
    for error in [
        cluster.uninstall_release(forged, None, &control),
        cluster.release_content(forged, &control).map(|_| ()),
    ] {
        assert!(matches!(&error, Err(Error::NotPossible(_))), "{error:?}");
    }
    test.kubectl(&["delete", "secret", "sh.helm.release.v1.forged.v1"]);
    cluster
        .uninstall_release(&releases[0], None, &control)
        .unwrap();
    assert_eq!(
        cluster.releases(&namespaces, &control),
        Ok(Releases::default())
    );
    assert!(test.try_kubectl(&["get", "configmap", "settings"]).is_err());
}
