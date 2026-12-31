use super::*;
use crate::{
    Check, Content, DrainOptions, DrainPlan, Object, Propagation, ReviewedChange, ShellOptions,
    testing::PATIENCE,
};

fn deployments() -> ResourceType {
    ResourceType::namespaced("apps", "v1", "Deployment", "deployments")
}

fn config_maps() -> ResourceType {
    ResourceType::namespaced("", "v1", "ConfigMap", "configmaps")
}

fn cron_jobs() -> ResourceType {
    ResourceType::namespaced("batch", "v1", "CronJob", "cronjobs")
}

fn perform(cluster: &Cluster, change: &Change) -> Changed {
    let mut changed = try_perform(cluster, change).unwrap();
    assert_eq!(changed.len(), 1);
    changed.remove(0)
}

fn deployment(image: &str, replicas: u32) -> String {
    format!(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata: {{name: web}}\nspec:\n  \
         replicas: {replicas}\n  selector: {{matchLabels: {{app: web}}}}\n  template:\n    \
         metadata: {{labels: {{app: web}}}}\n    spec:\n      \
         containers: [{{name: main, image: 'example.com/web:{image}'}}]\n"
    )
}

fn apply(yaml: &str, is_forced: bool) -> Change {
    Change::Apply {
        objects: Object::parse_manifest(yaml).unwrap(),
        is_forced,
        replaces_deleted: false,
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_manifest_shows_its_effect_before_it_changes_the_cluster() {
    let test = TestCluster::new("apply");
    let mut context = test.context.clone();
    context.namespace.clone_from(&test.namespace);
    let cluster = test.connect_through(&context);
    let control = Control::default();

    let manifest = format!(
        "{}---\napiVersion: v1\nkind: ConfigMap\nmetadata: {{name: settings}}\ndata: {{a: '1'}}\n",
        deployment("1", 1)
    );
    let reviewed = cluster.preview(&apply(&manifest, false), &control).unwrap();
    let preview = reviewed.effect();
    assert_eq!(preview.len(), 2);
    assert_eq!(preview[0].before, None);
    // The API server adds the default values to the preview.
    let after = preview[0].after.as_ref().unwrap();
    assert_eq!(after.json()["spec"]["strategy"]["type"], "RollingUpdate");
    assert!(test.try_kubectl(&["get", "deployment", "web"]).is_err());

    let changed = cluster.perform(&reviewed, &control).unwrap();
    assert_eq!(changed[1].object.name(), "settings");
    assert_eq!(test.get("configmap/settings")["data"]["a"], "1");

    // Another program manages the field now.
    test.kubectl(&["scale", "deployment", "web", "--replicas=3"]);
    let change = apply(&deployment("2", 1), false);
    let error = cluster.preview(&change, &control).unwrap_err();
    let Error::Conflict { fields, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(fields[0].field, ".spec.replicas");
    assert_eq!(fields[0].manager.as_deref(), Some("kubectl"));
    let changed = perform(&cluster, &apply(&deployment("2", 1), true));
    assert_eq!(changed.before.unwrap().json()["spec"]["replicas"], 3);
    assert_eq!(changed.after.unwrap().json()["spec"]["replicas"], 1);

    let error = cluster.preview(
        &apply("apiVersion: a.b/v1\nkind: C\nmetadata: {name: a}", false),
        &control,
    );
    assert!(matches!(error, Err(Error::NotFound(message)) if message.contains("no type C")));
    let invalid = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: b}\n---\n\
                   apiVersion: v1\nkind: ConfigMap\nmetadata: {name: 'A B'}\n";
    let reviewed = ReviewedChange::new(apply(invalid, false), vec![None, None], Vec::new());
    let error = cluster.perform(&reviewed, &control).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Partial {
                done: 1,
                total: 2,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_manifest_can_define_its_own_types() {
    let test = TestCluster::new("define");
    let cluster = test.connect();
    let control = Control::default();
    let group = format!("{}.example.com", test.namespace);
    let manifest = format!(
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {{name: shops.{group}}}\nspec:\n  group: {group}\n  scope: Namespaced\n  \
         names: {{kind: Shop, plural: shops}}\n  versions:\n  - name: v1\n    served: true\n    \
         storage: true\n    schema: {{openAPIV3Schema: {{type: object, \
         x-kubernetes-preserve-unknown-fields: true}}}}\n---\n\
         apiVersion: {group}/v1\nkind: Shop\nmetadata: {{name: a, namespace: {}}}\nspec: {{b: 1}}\n",
        test.namespace
    );
    // A preview needs the type, so the test names the missing objects itself.
    let reviewed = ReviewedChange::new(apply(&manifest, false), vec![None, None], Vec::new());
    let changed = cluster.perform(&reviewed, &control).unwrap();
    assert_eq!(changed[1].object.resource.plural, "shops");
    let shop = cluster.object(&changed[1].object, &control).unwrap();

    // The search for relatives covers types that the crate does not know.
    test.apply(&format!(
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: child\n  ownerReferences:\n  \
         - {{apiVersion: {group}/v1, kind: Shop, name: a, uid: {}}}\n",
        shop.uid()
    ));
    let relatives = cluster.relatives(&shop, &control).unwrap();
    assert_eq!(relatives.unreadable, []);
    assert_eq!(relatives.children.len(), 1);
    assert_eq!(relatives.children[0].object.label(), "configmap/child");
    test.kubectl(&["delete", "crd", &format!("shops.{group}")]);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn an_edit_keeps_the_changes_of_others() {
    let test = TestCluster::new("edit");
    let cluster = test.connect();
    let control = Control::default();
    test.apply("apiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\ndata: {x: '1', z: '1'}\n");
    let reference = test.reference(config_maps(), "a");
    let original = cluster.object(&reference, &control).unwrap();
    let edit = |value: &str| {
        let yaml = original.yaml().replace("x: \"1\"", value);
        assert_ne!(yaml, original.yaml());
        Change::Edit {
            object: reference.clone(),
            original: original.clone(),
            edited: Object::parse_manifest(&yaml).unwrap().remove(0),
        }
    };
    let change = |patch: &str| test.kubectl(&["patch", "configmap", "a", "--patch", patch]);
    change(r#"{"data": {"z": "2"}}"#);
    let preview = cluster.preview(&edit("x: '3'"), &control).unwrap();
    let after = preview.effect()[0].after.as_ref().unwrap();
    assert_eq!(after.json()["data"]["x"], "3");
    let after = perform(&cluster, &edit("x: '3'")).after.unwrap();
    assert_eq!(
        after.json()["data"],
        serde_json::json!({"x": "3", "z": "2"})
    );
    // Now the same field has another value.
    let error = try_perform(&cluster, &edit("x: '4'")).unwrap_err();
    let Error::Conflict { fields, .. } = error else {
        panic!("{error}");
    };
    assert_eq!(fields[0].field, ".data.x");

    test.kubectl(&["delete", "configmap", "a"]);
    test.kubectl(&["create", "configmap", "a"]);
    let error = try_perform(&cluster, &edit("x: '4'")).unwrap_err();
    assert!(error.to_string().contains("Another object has the name"));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_deployment_scales_restarts_and_returns() {
    let test = TestCluster::new("rollout");
    let cluster = test.connect();
    let control = Control::default();
    let web = test.reference(deployments(), "web");
    test.apply(&deployment("1", 2));
    test.apply(&deployment("2", 2));
    let scaled = perform(
        &cluster,
        &Change::Scale {
            object: web.clone(),
            replicas: 1,
        },
    );
    assert_eq!(scaled.after.unwrap().json()["spec"]["replicas"], 1);
    assert_eq!(test.get("deployment/web")["spec"]["replicas"], 1);

    let revisions = eventually("both revisions", || {
        let revisions = cluster.revisions(&web, &control).unwrap();
        (revisions.len() == 2).then_some(revisions)
    });
    assert_eq!(revisions[0].images, ["example.com/web:2"]);
    assert!(revisions[0].is_current && !revisions[1].is_current);
    let undo = |revision: u64| Change::Undo {
        object: web.clone(),
        revision,
    };
    let after = perform(&cluster, &undo(1)).after.unwrap();
    let template = &after.json()["spec"]["template"];
    assert_eq!(
        template["spec"]["containers"][0]["image"],
        "example.com/web:1"
    );
    assert!(template["metadata"]["labels"]["pod-template-hash"].is_null());
    eventually("the new number", || {
        let revisions = cluster.revisions(&web, &control).unwrap();
        (revisions[0].number == 3).then_some(())
    });
    assert!(matches!(
        try_perform(&cluster, &undo(3)),
        Err(Error::NotPossible(_))
    ));
    assert!(matches!(
        try_perform(&cluster, &undo(1)),
        Err(Error::NotFound(_))
    ));

    perform(&cluster, &Change::Restart(web.clone()));
    test.kubectl(&["rollout", "status", "deployment", "web", "--timeout=20s"]);
    let relatives = eventually("the end of the old pods", || {
        let object = cluster.object(&web, &control).unwrap();
        let relatives = cluster.relatives(&object, &control).unwrap();
        let pods = relatives.children.iter().map(|set| set.children.len());
        (pods.sum::<usize>() == 1).then_some(relatives.children)
    });
    assert_eq!(relatives.len(), 3);
    let set = relatives
        .iter()
        .find(|set| !set.children.is_empty())
        .unwrap();
    let pod = cluster.object(&set.children[0].object, &control).unwrap();
    let owners = cluster.owners(&pod, &control).unwrap();
    let kinds: Vec<_> = owners.iter().map(|owner| &*owner.resource.kind).collect();
    assert_eq!(kinds, ["ReplicaSet", "Deployment"]);
    let events = eventually("the events of the pod", || {
        let events = cluster.events(&pod, &control).unwrap();
        (!events.is_empty()).then_some(events)
    });
    assert!(
        events.iter().any(|event| event.reason == "Scheduled"),
        "{events:?}"
    );

    // The pods stay without their owner.
    perform(
        &cluster,
        &Change::Delete {
            object: web.clone(),
            propagation: Propagation::Orphan,
            grace_seconds: None,
        },
    );
    eventually("the deletion", || {
        matches!(cluster.object(&web, &control), Err(Error::NotFound(_))).then_some(())
    });
    assert!(test.get("replicasets")["items"][0]["metadata"]["ownerReferences"].is_null());
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_stateful_set_returns_to_an_old_revision() {
    let test = TestCluster::new("stateful");
    let cluster = test.connect();
    let control = Control::default();
    for (kind, plural) in [("StatefulSet", "statefulsets"), ("DaemonSet", "daemonsets")] {
        let manifest = |image: &str| {
            let manifest =
                deployment(image, 1).replace("kind: Deployment", &format!("kind: {kind}"));
            match kind {
                "DaemonSet" => manifest.replace("  replicas: 1\n", ""),
                _ => manifest,
            }
        };
        let object = test.reference(ResourceType::namespaced("apps", "v1", kind, plural), "web");
        test.apply(&manifest("1"));
        let count = |count: usize| {
            eventually("the revision", || {
                let revisions = cluster.revisions(&object, &control).unwrap();
                (revisions.len() == count).then_some(revisions)
            })
        };
        count(1);
        test.apply(&manifest("2"));
        let revisions = count(2);
        assert_eq!(revisions[1].images, ["example.com/web:1"]);
        assert_eq!(revisions[1].template.kind(), "PodTemplateSpec");
        let undo = Change::Undo {
            object: object.clone(),
            revision: revisions[1].number,
        };
        let after = perform(&cluster, &undo).after.unwrap();
        let container = &after.json()["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(container["image"], "example.com/web:1", "{kind}");
        test.kubectl(&["delete", kind, "web"]);
        eventually("the end of the revisions", || {
            let items = test.get("controllerrevisions")["items"].clone();
            items.as_array().unwrap().is_empty().then_some(())
        });
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_job_starts_again() {
    let test = TestCluster::new("jobs");
    let cluster = test.connect();
    test.kubectl(&[
        "create",
        "cronjob",
        "backup",
        "--image=a",
        "--schedule=0 0 1 1 *",
        "--",
        "true",
    ]);
    let cron_job = test.reference(cron_jobs(), "backup");
    let suspend = |is_suspended: bool| Change::SetSuspended {
        object: cron_job.clone(),
        is_suspended,
    };
    perform(&cluster, &suspend(true));
    assert_eq!(test.get("cronjob/backup")["spec"]["suspend"], true);
    perform(&cluster, &suspend(false));
    assert_eq!(test.get("cronjob/backup")["spec"]["suspend"], false);

    let job = perform(&cluster, &Change::Trigger(cron_job.clone())).object;
    assert!(job.name().starts_with("backup-manual-"), "{}", job.name());
    test.kubectl(&[
        "wait",
        "--for=condition=Complete",
        &format!("job/{}", job.name()),
    ]);
    let copy = perform(&cluster, &Change::Rerun(job.clone())).object;
    assert_ne!(copy, job);
    test.kubectl(&[
        "wait",
        "--for=condition=Complete",
        &format!("job/{}", copy.name()),
    ]);
    let control = Control::default();
    let cron_job = cluster.object(&cron_job, &control).unwrap();
    let relatives = cluster.relatives(&cron_job, &control).unwrap();
    let pods = relatives.children.iter().map(|job| job.children.len());
    assert_eq!(pods.collect::<Vec<_>>(), [1, 1]);
    assert!(matches!(
        try_perform(&cluster, &Change::Trigger(job)),
        Err(Error::NotPossible(_))
    ));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn single_values_change_without_the_others() {
    let test = TestCluster::new("values");
    let cluster = test.connect();
    test.kubectl(&[
        "create",
        "configmap",
        "a",
        "--from-literal=x=1",
        "--from-literal=y=2",
    ]);
    test.kubectl(&[
        "create",
        "secret",
        "generic",
        "a",
        "--from-literal=x=1",
        "--from-literal=y=2",
    ]);
    for object in [
        test.reference(config_maps(), "a"),
        test.reference(ResourceType::secrets(), "a"),
    ] {
        let set = |key: &str, value: &[u8]| Change::SetKey {
            object: object.clone(),
            key: key.to_owned(),
            value: Content::from(value.to_vec()),
        };
        perform(&cluster, &set("x", "ä".as_bytes()));
        perform(&cluster, &set("binary", &[0xff, 0]));
        let remove = Change::RemoveKey {
            object: object.clone(),
            key: "y".to_owned(),
        };
        let after = perform(&cluster, &remove).after.unwrap();
        let values = after.values();
        assert_eq!(values.len(), 2, "{values:?}");
        assert_eq!(values["x"].as_text(), Some("ä"));
        assert_eq!(values["binary"].as_bytes(), [0xff, 0]);
        let error = try_perform(&cluster, &set("not valid", b"")).unwrap_err();
        assert!(matches!(error, Error::Invalid(_)), "{error}");
    }
}

/// Starts a node for one test.
fn start_node(test: &TestCluster) -> String {
    let node = test.namespace.clone();
    test.apply(&format!(
        "apiVersion: v1\nkind: Node\nmetadata:\n  name: {node}\n  \
         annotations: {{kwok.x-k8s.io/node: fake}}\n  labels: {{only: {node}}}\n\
         spec: {{taints: [{{key: only, effect: NoSchedule}}]}}\n\
         status: {{allocatable: {{cpu: '8', memory: 16Gi, pods: '100'}}}}\n"
    ));
    node
}

#[test]
#[ignore = "needs a disposable cluster"]
fn the_check_of_a_deletion_keeps_the_object() {
    let test = TestCluster::new("check");
    let cluster = test.connect();
    let control = Control::default();
    let group = format!("{}.example.com", test.namespace);
    test.apply(&format!(
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: a}}\n---\n\
         apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\n\
         metadata: {{name: shops.{group}}}\nspec:\n  group: {group}\n  scope: Namespaced\n  \
         names: {{kind: Shop, plural: shops}}\n  \
         versions: [{{name: v1, served: true, storage: true, \
         schema: {{openAPIV3Schema: {{type: object}}}}}}]\n"
    ));
    let definition = format!("crd/shops.{group}");
    test.kubectl(&["wait", "--for=condition=Established", &definition]);
    test.apply(&format!(
        "apiVersion: {group}/v1\nkind: Shop\nmetadata: {{name: a}}\n"
    ));
    for resource in [
        ResourceType::namespaced("", "v1", "ConfigMap", "configmaps"),
        ResourceType::namespaced(&group, "v1", "Shop", "shops"),
    ] {
        let object = test.reference(resource, "a");
        let uid = cluster.object(&object, &control).unwrap().uid().to_owned();
        for grace_seconds in [None, Some(0)] {
            let reviewed = cluster
                .preview(
                    &Change::Delete {
                        object: object.clone(),
                        propagation: Propagation::Background,
                        grace_seconds,
                    },
                    &control,
                )
                .unwrap();
            assert_eq!(reviewed.check(), &Check::Accepted);
        }
        assert_eq!(cluster.object(&object, &control).unwrap().uid(), uid);
    }
    test.kubectl(&["delete", &definition]);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_drain_respects_the_disruption_budgets() {
    let test = TestCluster::new("drain");
    let cluster = test.connect();
    let control = Control::default();
    let node = start_node(&test);
    let place = format!(
        "nodeSelector: {{only: {node}}}\n      tolerations: [{{key: only, operator: Exists}}]"
    );
    let manifest =
        deployment("1", 2).replace("spec:\n      ", &format!("spec:\n      {place}\n      "));
    test.apply(&format!(
        "{manifest}---\napiVersion: policy/v1\nkind: PodDisruptionBudget\nmetadata: {{name: guard}}\n\
         spec: {{minAvailable: 2, selector: {{matchLabels: {{app: web}}}}}}\n"
    ));
    test.kubectl(&["rollout", "status", "deployment", "web", "--timeout=20s"]);
    eventually("the budget", || {
        (test.get("pdb/guard")["status"]["currentHealthy"] == 2).then_some(())
    });
    let plan = || cluster.pods_to_drain(&node, &control).unwrap();
    let first = plan();
    let checks = cluster.check_evictions(&first, &control).unwrap();
    let DrainPlan { pods, .. } = first;
    assert_eq!((pods.len(), checks.len()), (2, 2));
    for check in checks {
        assert!(
            matches!(&check, Check::Refused(error) if error.to_string().contains("guard")),
            "{check:?}"
        );
    }
    assert!(
        pods.iter()
            .all(|pod| !pod.has_local_data && !pod.is_unmanaged)
    );

    // A pod without an owner stops the drain before it changes the node.
    let single = format!(
        "apiVersion: v1\nkind: Pod\nmetadata: {{name: single}}\nspec:\n  nodeName: {node}\n  \
         tolerations: [{{key: only, operator: Exists}}]\n  containers: [{{name: a, image: a}}]\n"
    );
    test.apply(&single);
    let mut options = DrainOptions::default();
    let error = cluster
        .drain(&plan(), &options, &control, |_| ())
        .unwrap_err();
    assert!(error.to_string().contains("single"), "{error}");
    assert!(test.get(&format!("node/{node}"))["spec"]["unschedulable"].is_null());

    options.deletes_unmanaged = true;
    let mut is_released = false;
    let mut last = None;
    let start = std::time::Instant::now();
    let result = cluster.drain(&plan(), &options, &control, |progress| {
        assert!(start.elapsed() < PATIENCE * 2, "{progress:?}");
        let blocked = progress
            .remaining
            .iter()
            .filter_map(|pod| pod.wait_reason.as_ref());
        let blocked: Vec<_> = blocked.collect();
        if blocked.len() == 2 && !is_released {
            assert!(blocked[0].contains("guard"), "{blocked:?}");
            test.kubectl(&["delete", "pdb", "guard"]);
            is_released = true;
        }
        last = Some(progress);
    });
    assert_eq!(result, Ok(()));
    assert!(is_released);
    let last = last.unwrap();
    assert_eq!((last.total, last.remaining.len()), (3, 0));
    let cordoned = || test.get(&format!("node/{node}"))["spec"]["unschedulable"].clone();
    assert_eq!(cordoned(), true);
    perform(
        &cluster,
        &Change::SetSchedulable {
            node: node.clone(),
            is_schedulable: true,
        },
    );
    assert!(cordoned().is_null());
    test.kubectl(&["delete", "node", &node]);
}

/// Creates one object for each kind of change, and waits until they are at rest.
fn create_targets(test: &TestCluster) {
    test.apply(&format!(
        "{}---\napiVersion: v1\nkind: Secret\nmetadata: {{name: a}}\ndata: {{x: MQ==}}\n",
        deployment("1", 1)
    ));
    test.apply(&deployment("2", 1));
    test.kubectl(&[
        "create",
        "cronjob",
        "backup",
        "--image=a",
        "--schedule=0 0 1 1 *",
        "--",
        "true",
    ]);
    test.kubectl(&["create", "job", "once", "--image=a", "--", "true"]);
    test.kubectl(&["rollout", "status", "deployment", "web", "--timeout=20s"]);
    test.kubectl(&["wait", "--for=condition=Complete", "job/once"]);
}

/// Returns every kind of change for the objects of [`create_targets`].
fn every_change(test: &TestCluster, cluster: &Cluster, node: &str) -> Vec<Change> {
    let web = test.reference(deployments(), "web");
    let secret = test.reference(ResourceType::secrets(), "a");
    let original = cluster.object(&secret, &Control::default()).unwrap();
    let edited = original.yaml().replace("MQ==", "Mg==");
    let manifest = deployment("3", 1).replace(
        "{name: web}",
        &format!("{{name: web, namespace: {}}}", test.namespace),
    );
    vec![
        apply(&manifest, true),
        Change::Edit {
            object: secret.clone(),
            edited: Object::parse_manifest(&edited).unwrap().remove(0),
            original,
        },
        Change::Delete {
            object: web.clone(),
            propagation: Propagation::Background,
            grace_seconds: None,
        },
        Change::Restart(web.clone()),
        Change::Undo {
            object: web.clone(),
            revision: 1,
        },
        Change::Scale {
            object: web,
            replicas: 0,
        },
        Change::SetSchedulable {
            node: node.to_owned(),
            is_schedulable: false,
        },
        Change::SetSuspended {
            object: test.reference(cron_jobs(), "backup"),
            is_suspended: true,
        },
        Change::Trigger(test.reference(cron_jobs(), "backup")),
        Change::Rerun(test.reference(ResourceType::jobs(), "once")),
        Change::SetKey {
            object: secret.clone(),
            key: "x".to_owned(),
            value: Content::from(b"2".to_vec()),
        },
        Change::RemoveKey {
            object: secret,
            key: "x".to_owned(),
        },
    ]
}

/// Returns the identifiers and the versions of the objects of [`create_targets`].
fn state_of_targets(test: &TestCluster, node: &str) -> (String, Value) {
    let names = "deployments,replicasets,pods,secrets,cronjobs,jobs";
    let versions = "jsonpath={range .items[*]}{.kind}/{.metadata.name} {.metadata.uid} \
                    {.metadata.resourceVersion}{\"\\n\"}{end}";
    let node = test.get(&format!("node/{node}"))["spec"]["unschedulable"].clone();
    (test.kubectl(&["get", names, "--output", versions]), node)
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_new_object_with_the_same_name_does_not_change() {
    let test = TestCluster::new("replace");
    let control = Control::default();
    let cluster = test.connect();
    let node = start_node(&test);
    create_targets(&test);
    let changes = every_change(&test, &cluster, &node);
    let reviewed = changes.iter().map(|change| {
        let reviewed = cluster.preview(change, &control);
        reviewed.unwrap_or_else(|error| panic!("{change:?}: {error}"))
    });
    let reviewed: Vec<_> = reviewed.collect();
    let plan = cluster.pods_to_drain(&node, &control).unwrap();

    test.kubectl(&["delete", "deployment/web", "secret/a", "cronjob/backup"]);
    test.kubectl(&["delete", "job/once", "--cascade=foreground"]);
    test.kubectl(&["delete", "node", &node]);
    test.kubectl(&["wait", "--for=delete", "pods", "--all", "--timeout=20s"]);
    start_node(&test);
    create_targets(&test);
    let before = state_of_targets(&test, &node);
    for reviewed in &reviewed {
        let error = cluster.perform(reviewed, &control).unwrap_err();
        assert!(
            matches!(&error, Error::Outdated(message) if message.starts_with("Another")),
            "{:?}: {error}",
            reviewed.change()
        );
    }
    let error = cluster.drain(&plan, &DrainOptions::default(), &control, |_| ());
    assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
    assert_eq!(state_of_targets(&test, &node), before);

    // The same changes work after a new review.
    for change in &changes[3..] {
        try_perform(&cluster, change).unwrap();
    }
    test.kubectl(&["delete", "node", &node]);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_change_of_the_content_needs_a_new_review() {
    let test = TestCluster::new("review");
    let control = Control::default();
    let cluster = test.connect();
    test.apply(&deployment("1", 1));
    test.kubectl(&["create", "configmap", "a", "--from-literal=x=1"]);
    test.kubectl(&["rollout", "status", "deployment", "web", "--timeout=20s"]);
    let web = test.reference(deployments(), "web");
    let config_map = test.reference(config_maps(), "a");
    let original = cluster.object(&config_map, &control).unwrap();
    let edited = original.yaml().replace("x: \"1\"", "x: \"4\"");
    let namespace = &test.namespace;
    let new = |name: &str, value: &str| {
        apply(
            &format!(
                "apiVersion: v1\nkind: ConfigMap\nmetadata: {{name: {name}, \
                 namespace: {namespace}}}\ndata: {{y: '{value}'}}\n"
            ),
            false,
        )
    };
    let review = |change: &Change| cluster.preview(change, &control).unwrap();
    let scale = |replicas: u32| Change::Scale {
        object: web.clone(),
        replicas,
    };
    let reviewed = [
        review(&scale(5)),
        review(&Change::SetKey {
            object: config_map.clone(),
            key: "x".to_owned(),
            value: Content::from(b"3".to_vec()),
        }),
        review(&Change::RemoveKey {
            object: config_map.clone(),
            key: "x".to_owned(),
        }),
        review(&Change::Edit {
            object: config_map,
            original,
            edited: Object::parse_manifest(&edited).unwrap().remove(0),
        }),
        review(&new("a", "1")),
        review(&new("new", "1")),
    ];
    // A restart does not depend on the content.
    let restart = review(&Change::Restart(web.clone()));

    test.kubectl(&["scale", "deployment", "web", "--replicas=2"]);
    test.kubectl(&[
        "patch",
        "configmap",
        "a",
        "--patch",
        r#"{"data": {"z": "2"}}"#,
    ]);
    test.kubectl(&["create", "configmap", "new", "--from-literal=x=1"]);
    for reviewed in &reviewed {
        let error = cluster.perform(reviewed, &control).unwrap_err();
        assert!(
            matches!(&error, Error::Outdated(message) if message.contains("after your review")),
            "{:?}: {error}",
            reviewed.change()
        );
    }
    assert_eq!(test.get("deployment/web")["spec"]["replicas"], 2);
    let data = |name: &str| test.get(&format!("configmap/{name}"))["data"].clone();
    assert_eq!(data("a"), serde_json::json!({"x": "1", "z": "2"}));
    assert_eq!(data("new"), serde_json::json!({"x": "1"}));
    cluster.perform(&restart, &control).unwrap();

    // The state of a deployment changes while its pods start. The review stays valid.
    let version = || test.get("deployment/web")["metadata"]["resourceVersion"].clone();
    perform(&cluster, &scale(20));
    let (reviewed, reviewed_version) = (review(&scale(3)), version());
    eventually("the new state", || {
        (version() != reviewed_version).then_some(())
    });
    cluster.perform(&reviewed, &control).unwrap();
    assert_eq!(test.get("deployment/web")["spec"]["replicas"], 3);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_rollback_needs_a_new_review_after_another_rollout() {
    let test = TestCluster::new("rollback");
    let control = Control::default();
    let cluster = test.connect();
    let web = test.reference(deployments(), "web");
    test.apply(&deployment("1", 1));
    test.apply(&deployment("2", 1));
    eventually("both revisions", || {
        (cluster.revisions(&web, &control).unwrap().len() == 2).then_some(())
    });
    let undo = Change::Undo {
        object: web,
        revision: 1,
    };
    let image = || {
        let web = test.get("deployment/web");
        web["spec"]["template"]["spec"]["containers"][0]["image"].clone()
    };
    let reviewed = cluster.preview(&undo, &control).unwrap();
    test.apply(&deployment("3", 1));
    let error = cluster.perform(&reviewed, &control).unwrap_err();
    assert!(matches!(&error, Error::Outdated(_)), "{error}");
    assert_eq!(image(), "example.com/web:3");

    // The state of the deployment changes, but its content stays.
    let reviewed = cluster.preview(&undo, &control).unwrap();
    test.kubectl(&["rollout", "status", "deployment", "web", "--timeout=20s"]);
    cluster.perform(&reviewed, &control).unwrap();
    assert_eq!(image(), "example.com/web:1");
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_protected_context_refuses_every_change() {
    let test = TestCluster::new("protect");
    create_targets(&test);
    let control = Control::default();
    let cluster = Cluster::connect(&test.context, &test.environment(), true, &control).unwrap();
    let changes = every_change(&test, &cluster, "node-1");
    let before = state_of_targets(&test, "node-1");
    let refused = Err(Error::Protected(test.context.name.clone()));
    for change in &changes {
        // The preview changes nothing, so it is possible.
        let reviewed = cluster.preview(change, &control).unwrap();
        assert_eq!(cluster.perform(&reviewed, &control), refused, "{change:?}");
        // The protection of the connection works without the first check.
        let run = crate::changes::perform(&cluster.engine.connection, "default", &reviewed);
        assert_eq!(cluster.run(&control, run), refused, "{change:?}");
    }
    let options = DrainOptions {
        deletes_unmanaged: true,
        ..DrainOptions::default()
    };
    let plan = cluster.pods_to_drain("node-1", &control).unwrap();
    let drain = cluster.drain(&plan, &options, &control, |_| ());
    assert_eq!(drain, Err(Error::Protected(test.context.name.clone())));
    let pod = test.get("pods")["items"][0]["metadata"]["name"].clone();
    let pod = test.reference(ResourceType::pods(), pod.as_str().unwrap());
    let shell = cluster.shell(&pod, &ShellOptions::default(), &control);
    assert_eq!(
        shell.unwrap_err(),
        Error::Protected(test.context.name.clone())
    );
    let debugger = crate::DebugOptions {
        image: "busybox".to_owned(),
        target: None,
        command: Vec::new(),
        size: crate::WindowSize::default(),
    };
    let shell = cluster.debug_shell(&pod, &debugger, &control);
    assert_eq!(
        shell.unwrap_err(),
        Error::Protected(test.context.name.clone())
    );
    assert_eq!(state_of_targets(&test, "node-1"), before);

    // The same change works without the protection.
    cluster.set_protected(false);
    perform(&cluster, &changes[5]);
    assert_eq!(test.get("deployment/web")["spec"]["replicas"], 0);
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_deleted_object_can_come_back_from_its_definition() {
    let test = TestCluster::new("again");
    let (cluster, control) = (test.connect(), Control::default());
    let pod = "{metadata: {labels: {app: a}}, spec: {restartPolicy: Never, \
               containers: [{name: main, image: 'example.com/a:1'}]}}";
    test.apply(&format!(
        "{}---\napiVersion: v1\nkind: Service\nmetadata: {{name: web}}\n\
         spec: {{ports: [{{port: 80}}]}}\n\
         ---\napiVersion: batch/v1\nkind: Job\nmetadata: {{name: report}}\n\
         spec: {{template: {pod}}}\n\
         ---\napiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {{name: files}}\n\
         spec: {{accessModes: [ReadWriteOnce], resources: {{requests: {{storage: 1Gi}}}}}}\n\
         ---\napiVersion: v1\nkind: Secret\nmetadata: {{name: token}}\n\
         stringData: {{token: hunter2}}\n",
        deployment("1", 1)
    ));
    let types = [
        ("Deployment", deployments(), "web"),
        (
            "Service",
            ResourceType::namespaced("", "v1", "Service", "services"),
            "web",
        ),
        (
            "Job",
            ResourceType::namespaced("batch", "v1", "Job", "jobs"),
            "report",
        ),
        (
            "PersistentVolumeClaim",
            ResourceType::namespaced("", "v1", "PersistentVolumeClaim", "persistentvolumeclaims"),
            "files",
        ),
        ("Secret", ResourceType::secrets(), "token"),
    ];
    for (kind, resource, name) in types {
        let object = ObjectRef::new(resource, Some(&test.namespace), name);
        let deleted = perform(
            &cluster,
            &Change::Delete {
                object: object.clone(),
                propagation: Propagation::Background,
                grace_seconds: None,
            },
        );
        eventually(kind, || cluster.object(&object, &control).err());
        let before = deleted.before.unwrap();
        let change = Change::Apply {
            objects: vec![before.definition().unwrap()],
            is_forced: false,
            replaces_deleted: true,
        };
        let created = perform(&cluster, &change);
        assert_eq!(created.before, None, "{kind}");
        let after = created.after.unwrap();
        assert_ne!(after.uid(), before.uid(), "{kind}");
        assert_eq!(after.values(), before.values(), "{kind}");
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn an_object_cannot_come_back_during_its_deletion() {
    let test = TestCluster::new("ending");
    let cluster = test.connect();
    let map = |finalizers: &str| {
        format!(
            "apiVersion: v1\nkind: ConfigMap\n\
             metadata: {{name: settings, namespace: {}, finalizers: [{finalizers}]}}\n",
            test.namespace
        )
    };
    test.apply(&map("example.com/keep"));
    test.kubectl(&["delete", "configmap", "settings", "--wait=false"]);
    let again = Change::Apply {
        objects: Object::parse_manifest(&map("")).unwrap(),
        is_forced: false,
        replaces_deleted: true,
    };
    let error = try_perform(&cluster, &again).unwrap_err();
    assert!(error.to_string().contains("still deletes"), "{error}");
    // Another change can be the one that lets the deletion end.
    let text = map("example.com/keep") + "data: {step: done}\n";
    try_perform(&cluster, &apply(&text, true)).unwrap();
    let patch = r#"--patch={"metadata":{"finalizers":null}}"#;
    test.kubectl(&["patch", "configmap", "settings", "--type=merge", patch]);
    try_perform(&cluster, &again).unwrap();
}
