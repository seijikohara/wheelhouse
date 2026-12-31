//! Tests of the changes that did not run, or whose result is not known.

use gpui_kit::{ClipboardItem, KeyDownEvent, Keystroke};
use wheelhouse_core::{Check, Control, RemainingPod};

use super::*;
use crate::{engine::Api as _, testing::context};

impl TestApp<'_> {
    /// Returns the lines of the difference on the screen.
    fn difference(&mut self) -> String {
        self.cx
            .write_to_clipboard(ClipboardItem::new_string(String::new()));
        self.click("differences");
        self.press("cmd-a");
        self.press("cmd-c");
        let copied = self.cx.read_from_clipboard();
        copied.and_then(|item| item.text()).unwrap_or_default()
    }

    /// Changes an object as another person or program would do.
    fn change(&self, kind: &str, name: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let mut json = self.json(kind, name);
        change(&mut json);
        self.engine.staging.put(json);
    }

    /// Opens the dialog for a new number of pods.
    fn scale_web(&mut self, replicas: &str) {
        self.run(ObjectCommand::Scale, self.object("Deployment", "web"));
        self.press("cmd-a");
        self.input(replicas);
        self.wait(Duration::from_secs(1));
    }

    /// Opens the dialog that sets the region of a config map.
    fn set_region(&mut self, region: &str) {
        let object = self.object("ConfigMap", "api-settings");
        self.propose(|proposals| proposals.set_key(&object, "region", region));
    }

    /// Opens the dialog for a change.
    fn propose(&mut self, proposal: impl FnOnce(&Proposals<'_>) -> Proposal) {
        let model = self
            .cluster()
            .read_with(self.cx, |cluster, _| cluster.model().clone());
        self.cx
            .update_window(self.window, |_, window, cx| {
                let proposal = proposal(&Proposals::new(model.read(cx)));
                review::open(&model, proposal, window, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Returns a value of a config map.
    fn setting(&self, name: &str, key: &str) -> serde_json::Value {
        self.json("ConfigMap", name)["data"][key].clone()
    }

    /// Confirms the undo of the last change.
    fn undo(&mut self) {
        self.click("undo");
        self.wait(Duration::from_secs(1));
        self.click("perform");
        self.wait(Duration::from_secs(1));
    }

    /// Repeats a key that the user holds for two seconds.
    fn hold(&mut self, key: &'static str) {
        for _ in 0..20 {
            self.has("window");
            let mut window = VisualTestContext::from_window(self.window, self.cx);
            window.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: true,
                prefer_character_input: false,
            });
            self.wait(Duration::from_millis(100));
        }
    }
}

/// The answer of a cluster that refuses a change.
fn refused() -> Error {
    Error::Invalid("a webhook refuses the change".to_owned())
}

#[gpui_kit::test]
fn a_double_click_does_not_perform_an_unseen_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.fail("delete deployment/web", refused());
    let objects = ["api", "web"].map(|name| app.object("Deployment", name));
    app.run_all(ObjectCommand::Delete, &objects);
    app.engine.staging.forget_calls();
    // The first click fails at once, and the second one follows immediately.
    app.click("perform");
    app.click("perform");
    assert_eq!(
        app.calls(),
        ["delete deployment/api", "delete deployment/web"]
    );
    app.wait(Duration::from_secs(1));
    assert_eq!(app.engine.staging.previews(), ["delete deployment/web"]);
    assert!(
        app.difference().contains("kind: Deployment"),
        "{}",
        app.difference()
    );
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["delete deployment/web"]);
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn each_attempt_needs_a_new_preview(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine
        .staging
        .fail("schedulable node-a false", refused());
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    // The user presses the button between all steps of the work.
    for _ in 0..500 {
        if app.has("perform") {
            app.click_during_work("perform");
        }
        app.cx.executor().advance_clock(Duration::from_millis(10));
        app.cx.executor().tick();
        let (calls, previews) = (app.calls(), app.engine.staging.previews());
        assert!(calls.len() <= previews.len(), "{calls:?} {previews:?}");
    }
    assert_eq!(app.calls().len(), 2);
    assert_eq!(app.engine.staging.previews().len(), 2);
}

#[gpui_kit::test]
fn a_replaced_object_stays_until_the_next_review(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let objects = ["api", "web", "cart"].map(|name| app.object("Deployment", name));
    app.run_all(ObjectCommand::Delete, &objects);
    app.change("Deployment", "web", |json| {
        json["metadata"]["uid"] = "another".into();
        json["spec"]["replicas"] = 17.into();
    });
    app.click("perform");
    app.wait(Duration::from_secs(1));
    // The other objects do not depend on the replaced one.
    let staging = app.engine.staging.clone();
    assert!(staging.json("Deployment", "web").is_some());
    assert!(staging.json("Deployment", "api").is_none());
    assert!(staging.json("Deployment", "cart").is_none());
    let reason = app.shown_in("review-failure");
    assert!(reason.contains("2 of 3 objects changed"), "{reason}");
    let explanation = "web: Another Deployment has the name \"web\" now. The change did not run";
    assert!(reason.contains(explanation), "{reason}");
    // The new difference contains the object that the next attempt deletes.
    assert!(
        app.difference().contains("replicas: 17"),
        "{}",
        app.difference()
    );
    staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["delete deployment/web"]);
    assert!(staging.json("Deployment", "web").is_none());
}

#[gpui_kit::test]
fn a_changed_object_stays_until_the_next_review(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.set_region("us-east");
    assert!(app.difference().contains("timeout-ms: \"1500\""));
    app.change("ConfigMap", "api-settings", |json| {
        json["data"]["timeout-ms"] = "9000".into();
    });
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let region =
        |app: &TestApp<'_>| app.json("ConfigMap", "api-settings")["data"]["region"].clone();
    assert_eq!(region(&app), "eu-north");
    let reason = app.shown_in("review-error");
    assert!(reason.contains("changed after your review"), "{reason}");
    let difference = app.difference();
    assert!(difference.contains("timeout-ms: \"9000\""), "{difference}");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(region(&app), "us-east");
}

#[gpui_kit::test]
fn the_number_of_pods_follows_the_cluster(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.scale_web("4");
    app.change("Deployment", "web", |json| {
        json["spec"]["replicas"] = 9.into()
    });
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 9);
    let explanation = app.shown_in("explanation");
    assert!(
        explanation.contains("Kubernetes stops 5 pods"),
        "{explanation}"
    );
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 4);
    // The way back leads to the number at the time of the change.
    app.click("undo");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 9);
}

#[gpui_kit::test]
fn a_held_key_performs_no_unseen_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    // The user holds the key before the cluster checked the number.
    app.run(ObjectCommand::Scale, app.object("Deployment", "web"));
    app.press("cmd-a");
    app.input("4");
    app.press("enter");
    app.hold("enter");
    assert!(app.calls().is_empty(), "{:?}", app.calls());
    // The key is still down when the dialog shows another number of pods.
    app.change("Deployment", "web", |json| {
        json["spec"]["replicas"] = 9.into()
    });
    app.press("enter");
    app.hold("enter");
    assert_eq!(app.calls(), ["scale deployment/web to 4"]);
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 9);
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 4);
}

#[gpui_kit::test]
fn a_held_key_does_nothing_without_a_focused_element(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let call = "schedulable node-a false";
    app.engine.staging.fail(call, refused());
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    app.press_during_work("enter");
    app.focus_dialog();
    app.hold("enter");
    assert_eq!(app.calls(), [call]);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), [call, call]);
}

#[gpui_kit::test]
fn an_undo_after_a_lost_answer_restores_the_first_value(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let call = "set configmap/api-settings region";
    app.set_region("us-east");
    app.engine.staging.fail(call, lost_answer());
    app.click("perform");
    app.wait(Duration::from_secs(1));
    // The change is in effect, so the next attempts have no effect.
    assert_eq!(app.setting("api-settings", "region"), "us-east");
    app.engine.staging.fail(call, lost_answer());
    app.click("perform");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    // The undo keeps the later changes of other values.
    app.change("ConfigMap", "api-settings", |json| {
        json["data"]["timeout-ms"] = "9000".into();
    });
    app.undo();
    assert_eq!(app.setting("api-settings", "region"), "eu-north");
    assert_eq!(app.setting("api-settings", "timeout-ms"), "9000");
}

#[gpui_kit::test]
fn an_undo_returns_to_the_change_of_another_person(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.set_region("us-east");
    let call = "set configmap/api-settings region";
    app.engine.staging.fail(call, lost_answer());
    app.click("perform");
    app.change("ConfigMap", "api-settings", |json| {
        json["data"]["region"] = "ap-south".into();
    });
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.setting("api-settings", "region"), "us-east");
    // The user saw this value before the second attempt.
    app.undo();
    assert_eq!(app.setting("api-settings", "region"), "ap-south");
}

#[gpui_kit::test]
fn an_undo_after_a_partial_change_restores_all_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = ["first", "second", "third"];
    let object = |name: &str, size: &str| {
        serde_json::json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": name, "namespace": "shop", "uid": name},
            "data": {"size": size},
        })
    };
    for name in names {
        app.engine.staging.put(object(name, "small"));
    }
    let objects = names.map(|name| Object::new(object(name, "large")).unwrap());
    app.propose(|proposals| proposals.apply(objects.to_vec(), false));
    let partial = Error::Partial {
        done: 1,
        total: 3,
        error: Box::new(refused()),
    };
    app.engine.staging.fail("apply 3 objects", partial);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.setting("first", "size"), "large");
    assert_eq!(app.setting("second", "size"), "small");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(names.map(|name| app.setting(name, "size")), ["large"; 3]);
    app.undo();
    assert_eq!(names.map(|name| app.setting(name, "size")), ["small"; 3]);
}

#[gpui_kit::test]
fn a_change_without_an_effect_has_no_undo(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.set_region("eu-north");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform") && !app.has("undo"));
    app.set_region("us-east");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(app.has("undo"));
}

/// The server of a context after a change of the kubeconfig.
const NEW_SERVER: &str = "https://10.1.2.3:6443";

fn server_changed() -> Error {
    Error::ServerChanged {
        context: "staging".to_owned(),
        server: NEW_SERVER.to_owned(),
    }
}

impl TestApp<'_> {
    /// Returns the servers of the open clusters.
    fn servers(&self) -> Vec<String> {
        self.shell.read_with(self.cx, |shell, cx| {
            let tabs = shell.tabs.iter();
            let models = tabs.map(|tab| tab.read(cx).model().read(cx));
            models.map(|model| model.context().server.clone()).collect()
        })
    }

    /// Opens the dialog that returns a release to an earlier revision.
    pub(super) fn ask_to_roll_back(&mut self) {
        self.press("cmd-6");
        self.press("end");
        self.click(3_usize);
        self.click(("changes", 3_u32));
        self.click(("roll-back", 3_u32));
    }
}

#[gpui_kit::test]
fn a_context_with_another_server_needs_a_new_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.move_context("staging", NEW_SERVER);
    // The list still shows the earlier server.
    app.click(("context", 0_usize));
    assert!(app.read(|model| model.api().is_none()));
    let title = app.shown_in("placeholder-title");
    assert_eq!(title, "staging leads to another server");
    assert!(!app.has("connect"));
    app.click("select-context");
    app.click(("context", 0_usize));
    assert!(app.read(|model| model.api().is_some()));
    assert_eq!(app.servers().last().unwrap(), NEW_SERVER);
}

#[gpui_kit::test]
fn a_reconnect_to_another_server_needs_a_new_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    // The watches read the changed kubeconfig after a reconnect.
    app.engine.move_context("staging", NEW_SERVER);
    app.engine.staging.interrupt_with(server_changed());
    app.wait(Duration::from_secs(2));
    assert!(app.read(|model| model.api().is_none()));
    let title = app.shown_in("placeholder-title");
    assert_eq!(title, "staging leads to another server");
    app.engine.staging.restore();
    app.click("select-context");
    app.click(("context", 0_usize));
    assert!(app.read(|model| model.api().is_some()));
    assert_eq!(app.servers().last().unwrap(), NEW_SERVER);
}

#[gpui_kit::test]
fn a_helm_command_for_another_server_ends_the_connection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.ask_to_roll_back();
    app.engine.move_context("staging", NEW_SERVER);
    app.engine
        .staging
        .fail("helm rollback search 3", server_changed());
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let reason = app.shown_in("review-error");
    assert!(reason.contains(NEW_SERVER), "{reason}");
    assert!(app.read(|model| model.api().is_none()));
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().is_empty());
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    app.click("select-context");
    app.click(("context", 0_usize));
    assert_eq!(app.servers().last().unwrap(), NEW_SERVER);
}

#[gpui_kit::test]
fn an_ended_connection_keeps_the_open_shell(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let pod = app.pod("web");
    app.show_tab(pod, DetailTab::Shell);
    app.click("open-shell");
    app.model(|model, cx| model.leave(server_changed(), cx));
    assert!(app.has("select-context") && app.has("shell"));
    // Another shell needs a connection.
    app.press("ctrl-d");
    app.wait(Duration::from_secs(1));
    app.engine.staging.forget_calls();
    app.click("start-shell-again");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().is_empty());
    assert!(app.has("start-shell-again"));
}

#[gpui_kit::test]
fn an_ended_connection_keeps_the_edited_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    app.model(|model, cx| model.leave(server_changed(), cx));
    assert!(app.has("select-context") && app.has("review-yaml"));
}

#[gpui_kit::test]
fn a_comparison_needs_a_new_selection_for_another_server(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Comparison(None));
    app.engine.move_context("production", NEW_SERVER);
    app.click("start-comparison");
    let title = app.shown_in("placeholder-title");
    assert!(title.contains("production"), "{title}");
    // Nothing compares with the new server before the user selects it.
    assert!(!app.has("retry-comparison"));
    app.click("start-comparison");
    assert!(app.comparison().is_none());
    assert!(app.read(|model| model.api().is_some()));
    // The list contains the new server.
    app.click("right-context");
    app.press("down");
    app.press("down");
    app.press("enter");
    app.click("start-comparison");
    assert!(app.comparison().is_some());
}

/// The answer of an API server to an eviction that a disruption budget forbids.
const BLOCKED: &str = "Cannot evict pod as it would violate the pod's disruption budget. The \
                       disruption budget web needs 2 healthy pods and has 2 currently";

impl TestApp<'_> {
    /// Returns the names of the running pods on a node.
    fn pods_on(&self, node: &str) -> Vec<String> {
        let plan = self.engine.staging.pods_to_drain(node, &Control::default());
        let pods = plan.unwrap().pods.into_iter();
        pods.map(|pod| pod.pod.name().to_owned()).collect()
    }

    /// Opens the dialog for a drain whose first pods still run at its end.
    fn ask_for_a_stopping_drain(&mut self, count: usize, reason: Error) -> Vec<String> {
        let names: Vec<String> = self.pods_on("node-a").into_iter().take(count).collect();
        let remaining = names.iter().map(|name| RemainingPod {
            pod: self.object("Pod", name),
            wait_reason: Some(BLOCKED.to_owned()),
        });
        let error = Error::DrainStopped {
            node: "node-a".to_owned(),
            remaining: remaining.collect(),
            error: Box::new(reason),
        };
        self.engine.staging.fail("drain node-a", error);
        self.run(ObjectCommand::Drain, self.object("Node", "node-a"));
        names
    }
}

#[gpui_kit::test]
fn a_drain_names_its_pods(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = app.pods_on("node-a");
    app.run(ObjectCommand::Drain, app.object("Node", "node-a"));
    let shown = app.shown_in("drain-pods");
    assert!(names.iter().all(|name| shown.contains(name)), "{shown}");
    // The drain works with the pods on the screen, and not with a later list.
    app.change("Pod", &names[0], |json| {
        json["metadata"]["name"] = "a-later-pod".into();
        json["metadata"]["uid"] = "a-later-pod".into();
    });
    assert_eq!(app.pods_on("node-a").len(), names.len() + 1);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let call = format!("drain node-a with {} pods", names.len());
    assert_eq!(app.calls(), [call]);
}

#[gpui_kit::test]
fn a_drain_shows_the_pods_that_the_cluster_keeps(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = app.pods_on("node-a");
    let budget = Error::Rejected {
        code: 429,
        message: "The disruption budget guard needs 2 healthy pods".to_owned(),
    };
    let staging = app.engine.staging.clone();
    staging.answer_check(&names[0], Check::Refused(budget));
    app.run(ObjectCommand::Drain, app.object("Node", "node-a"));
    let checks = app.shown_in("review-checks");
    let start = format!("The cluster refuses 1 of {} evictions now", names.len());
    assert!(checks.starts_with(&start), "{checks}");
    assert!(
        checks.contains(&names[0]) && checks.contains("budget guard"),
        "{checks}"
    );
    // The drain waits for the budget, so the user can start it.
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 1);
}

#[gpui_kit::test]
fn a_deletion_shows_the_answer_of_the_cluster_for_each_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Delete, app.object("Deployment", "cart"));
    assert!(!app.has("review-checks"));
    app.press("escape");
    app.wait(Duration::from_secs(1));

    let staging = app.engine.staging.clone();
    let forbidden = Error::Forbidden("deployments is forbidden".to_owned());
    staging.answer_check("web", Check::Refused(forbidden));
    staging.answer_check("api", Check::Unavailable("The webhook a is old".to_owned()));
    let objects = ["api", "web", "cart"].map(|name| app.object("Deployment", name));
    app.run_all(ObjectCommand::Delete, &objects);
    let checks = app.shown_in("review-checks");
    assert_eq!(
        checks,
        "The cluster refuses 1 of 3 deletions now. \
         web: You have no permission: deployments is forbidden. \
         The cluster did not check 1 of 3 deletions. The webhook a is old"
    );
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 3);
}

#[gpui_kit::test]
fn a_closed_dialog_ends_the_checks(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let staging = app.engine.staging.clone();
    for (command, object, closes) in [
        (
            ObjectCommand::Delete,
            ("Deployment", "web"),
            "cancel-change",
        ),
        (ObjectCommand::Drain, ("Node", "node-a"), "cancel-change"),
        (ObjectCommand::Drain, ("Node", "node-a"), "perform"),
    ] {
        app.run(command, app.object(object.0, object.1));
        assert!(!staging.has_ended_questions());
        app.click(closes);
        assert!(staging.has_ended_questions(), "{command:?}");
        app.wait(Duration::from_secs(1));
    }
}

#[gpui_kit::test]
fn a_stopped_drain_tells_the_state_of_the_node(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = app.ask_for_a_stopping_drain(2, Error::Canceled);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let reason = app.shown_in("review-error");
    assert!(reason.starts_with("You stopped the drain."), "{reason}");
    assert!(
        reason.contains("node-a stays closed for new pods"),
        "{reason}"
    );
    assert!(reason.contains("2 pods still run"), "{reason}");
    assert!(names.iter().all(|name| reason.contains(name)), "{reason}");
    let waiting = format!("{} in shop waits: {BLOCKED}", names[0]);
    assert!(reason.contains(&waiting), "{reason}");
    app.click("copy-uncordon");
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.unwrap(), "kubectl --context=staging uncordon node-a");
    // The dialog leads to the way back.
    app.click("uncordon");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("review-error"));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().last().unwrap(), "schedulable node-a true");
    assert_eq!(app.json("Node", "node-a")["spec"]["unschedulable"], false);
}

#[gpui_kit::test]
fn another_drain_needs_a_new_agreement(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.add_local_data();
    let outdated = Error::Outdated("New pods appeared after your review: job".to_owned());
    app.ask_for_a_stopping_drain(1, outdated);
    app.click("delete-local-data");
    app.click("perform");
    // The second click of a double click does not start another drain.
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 1);
    let reason = app.shown_in("review-error");
    assert!(
        reason.contains("New pods appeared after your review"),
        "{reason}"
    );
    // The first part of the drain did run.
    assert!(!reason.contains("did not run"), "{reason}");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(
        app.calls().len(),
        1,
        "the user did not agree to the new list"
    );
    app.click("delete-local-data");
    assert!(app.has("review-error"), "the node is still closed");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 2);
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn a_release_with_a_problem_does_not_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.damage_release("search", 4);
    app.press("cmd-6");
    app.press("end");
    let reason = app.shown_in("release-problem");
    assert!(reason.contains("contains another release"), "{reason}");
    app.click("uninstall");
    assert!(!app.has("perform"));
    // The tab with the history. Helm starts each change from the newest revision.
    app.click(3_usize);
    app.click(("roll-back", 3_u32));
    assert!(!app.has("perform"));
    // The other releases stay available.
    app.click(("release", 0_usize));
    assert!(!app.has("release-problem"));
    app.click("uninstall");
    assert!(app.has("perform"));
}

#[gpui_kit::test]
fn a_problem_of_an_earlier_revision_protects_the_release(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.damage_release("search", 2);
    app.press("cmd-6");
    app.press("end");
    let reason = app.shown_in("release-problem");
    assert!(reason.contains("search.v2"), "{reason}");
    app.click("uninstall");
    app.click(3_usize);
    app.click(("roll-back", 3_u32));
    assert!(!app.has("perform"));
    assert!(app.calls().is_empty());
}

#[gpui_kit::test]
fn an_uninstallation_without_an_answer_can_be_in_effect(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine
        .staging
        .fail("helm uninstall search", lost_answer());
    app.press("cmd-6");
    app.press("end");
    app.click("uninstall");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let reason = app.shown_in("review-error");
    assert!(reason.contains("The change can be in effect"), "{reason}");
    assert!(reason.contains("Check the present state"), "{reason}");
}

#[gpui_kit::test]
fn a_shell_can_run_the_commands_of_helm(cx: &mut TestAppContext) {
    let app = TestApp::new(cx);
    let context = context("my lab; ls", "shop", "https://192.168.4.10:6443", None);
    let engine = app.engine.clone();
    let model = app.cx.new(|cx| ClusterModel::new(engine, context, cx));
    let release = app
        .engine
        .staging
        .releases(&Namespaces::All, &Control::default());
    let releases = release.unwrap().releases;
    let release = releases[0].clone();
    let other = releases.iter().find(|release| release.name == "rates");
    let command = model.read_with(app.cx, |model, _| {
        let proposal = Proposals::new(model).uninstall_release(other.unwrap());
        proposal.commands[0].clone()
    });
    assert!(
        command.starts_with("HELM_DRIVER=configmap helm "),
        "{command}"
    );
    let commands = model.read_with(app.cx, |model, _| {
        let proposals = Proposals::new(model);
        [
            proposals.roll_back_release(&release).commands,
            proposals.uninstall_release(&release).commands,
        ]
    });
    let start = "helm '--kube-context=my lab; ls' --namespace=shop";
    assert_eq!(commands[0], [format!("{start} rollback edge-proxy 7")]);
    assert_eq!(commands[1], [format!("{start} uninstall edge-proxy")]);
}

#[gpui_kit::test]
fn a_comparison_marks_a_context_without_verification(cx: &mut TestAppContext) {
    let mut app = TestApp::with(InventedEngine::without_verification(), cx);
    app.open("staging");
    app.show(Destination::Comparison(None));
    // Both warnings are visible before the first connection to the other context.
    for (side, name) in [(0_usize, "staging"), (1, "production")] {
        let warning = app.shown_in(("no-verification", side));
        assert_eq!(warning, format!("{name} does not verify the server"));
    }
    let mut app = TestApp::new(app.cx);
    app.open("staging");
    app.show(Destination::Comparison(None));
    assert!(!app.has(("no-verification", 1_usize)));
}
