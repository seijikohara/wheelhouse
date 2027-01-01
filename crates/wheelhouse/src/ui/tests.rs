//! Tests of the window with invented clusters.

mod failures;
mod list;
mod settings;
mod sidebar;
mod small_window;
mod stopping;
mod tabs;
mod voiceover;

use std::{sync::Arc, time::Duration};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, Hsla, InputEvent as _,
    MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, Role, TestAppContext,
    VisualTestContext, Window,
    base::Root,
    point, px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use wheelhouse_core::{
    Context as ClusterContext, Control, Error, Namespaces, Notice, Object, ObjectRef, Owner,
    Releases, ResourceType,
};
use wheelhouse_insight::{Health, Side};

use super::{ClusterView, Shell, dialogs::review, object_commands::ObjectCommand, sidebar::Place};
use crate::{
    actions::{self, ApplyManifest},
    engine::Engine as _,
    model::{
        ClusterModel, Connection, Destination, DetailTab,
        cluster::UNLOCK_CHECK_INTERVAL,
        comparison::Comparison,
        proposal::{Proposal, Proposals},
    },
    quit::QuitQuestion,
    settings::{Settings, Values},
    testing::{InventedEngine, resource},
    theme::{self, health_color},
};

/// The window of the app.
struct TestApp<'a> {
    cx: &'a mut TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    engine: Arc<InventedEngine>,
}

impl<'a> TestApp<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        Self::with(InventedEngine::default(), cx)
    }

    fn with(engine: InventedEngine, cx: &'a mut TestAppContext) -> Self {
        Self::with_values(engine, Values::default(), cx)
    }

    fn with_values(engine: InventedEngine, values: Values, cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            wheelhouse_terminal::init(cx);
            Settings::temporary(values, cx);
            actions::init(cx);
            cx.set_reduce_motion(true);
        });
        let engine = Arc::new(engine);
        let mut shell = None;
        let window = cx.open_window(size(px(1_440.), px(900.)), |window, cx| {
            let view = cx.new(|cx| Shell::new(engine.clone(), window, cx));
            shell = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        Self {
            cx,
            window: window.into(),
            shell: shell.unwrap(),
            engine,
        }
    }

    fn press(&mut self, key: &str) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.press(key, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Presses a key, holds it until macOS repeats it, and releases it.
    fn press_long(&mut self, key: &str) {
        const REPEATS: usize = 5;
        for is_held in std::iter::once(false).chain([true; REPEATS]) {
            self.act(|window, cx| window.key_down(key, is_held, cx));
        }
        self.act(|window, cx| window.key_up(key, cx));
    }

    /// Moves the focus with the Tab key to an element.
    fn focus_by_tab(&mut self, id: impl Into<ElementId>) {
        const MOST_STOPS: usize = 100;
        let id = id.into();
        for _ in 0..MOST_STOPS {
            if self.has_focus(id.clone()) {
                return;
            }
            self.press("tab");
        }
        panic!("The Tab key does not reach {id:?}");
    }

    /// Changes the window, and waits for the work that follows.
    fn act(&mut self, act: impl FnOnce(&mut Window, &mut App)) {
        self.cx
            .update_window(self.window, |_, window, cx| act(window, cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    fn input(&mut self, text: &str) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.input(text, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.click(id, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Clicks the element with a name for VoiceOver.
    fn click_name(&mut self, name: &str) {
        self.act(|window, cx| {
            window.render_frame(cx);
            let center = window.find_by_label(name).bounds().center();
            window.pointer_down(center, MouseButton::Left, cx);
            window.pointer_up(center, MouseButton::Left, cx);
        });
    }

    /// Presses a key while the work in the background waits.
    fn press_during_work(&mut self, key: &str) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.press(key, cx);
            })
            .unwrap();
    }

    /// Clicks while the work in the background waits.
    fn click_during_work(&mut self, id: impl Into<ElementId>) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.click(id, cx);
            })
            .unwrap();
    }

    /// Gives the focus to the open dialog itself, as if the focused element disappeared.
    fn focus_dialog(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.blur(cx);
                window.render_frame(cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Lets the time pass, for example until a closed dialog has returned the focus.
    fn wait(&mut self, time: Duration) {
        self.has("window");
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    fn has_focus(&mut self, id: impl Into<ElementId>) -> bool {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).focused() == Some(true)
            })
            .unwrap()
    }

    fn has(&mut self, id: impl Into<ElementId>) -> bool {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            })
            .unwrap()
    }

    /// Opens the context with this name, and connects to it.
    fn open(&mut self, name: &str) {
        let context = self.context(name);
        let shell = self.shell.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                shell.update(cx, |shell, cx| shell.open(&context, window, cx));
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn context(&self, name: &str) -> ClusterContext {
        let contexts = self.engine.contexts(&[]).remove(0).contexts.unwrap();
        contexts
            .into_iter()
            .find(|context| context.name == name)
            .unwrap()
    }

    fn cluster(&self) -> Entity<ClusterView> {
        self.shell
            .read_with(self.cx, |shell, _| shell.cluster().unwrap().clone())
    }

    fn place(&self) -> Place {
        self.cluster()
            .read_with(self.cx, |cluster, _| cluster.place().clone())
    }

    fn read<T>(&self, read: impl FnOnce(&ClusterModel) -> T) -> T {
        self.cluster()
            .read_with(self.cx, |cluster, cx| read(cluster.model().read(cx)))
    }

    fn model(&mut self, act: impl FnOnce(&mut ClusterModel, &mut Context<ClusterModel>)) {
        let model = self
            .cluster()
            .read_with(self.cx, |cluster, _| cluster.model().clone());
        model.update(self.cx, act);
        self.cx.run_until_parked();
    }

    fn show(&mut self, destination: Destination) {
        self.model(|model, cx| model.show(destination, cx));
    }
}

/// Clicks a place while the window does not draw. The kit draws before and after each event.
fn click_without_drawing(
    position: Point<Pixels>,
    button: MouseButton,
    window: &mut Window,
    cx: &mut App,
) {
    let modifiers = window.modifiers();
    let down = MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    let up = MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(down.to_platform_input(), cx);
    window.dispatch_event(up.to_platform_input(), cx);
}

#[gpui_kit::test]
fn the_app_connects_only_after_a_click(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(
        app.shell
            .read_with(app.cx, |shell, _| shell.cluster().is_none())
    );
    app.click(("context", 0_usize));
    assert!(app.read(|model| model.api().is_some()));
    assert_eq!(app.place(), Place::Attention);
}

#[gpui_kit::test]
fn a_connection_without_verification_shows_a_warning(cx: &mut TestAppContext) {
    let engine = InventedEngine::without_verification();
    let id = engine.contexts(&[]).remove(0).contexts.unwrap()[0].id();
    let values = Values {
        tabs: vec![id],
        ..Values::default()
    };
    let mut app = TestApp::with_values(engine, values, cx);
    let warning = "does not verify the server";
    assert!(app.shown_cluster().contains(warning));
    assert!(app.has("no-verification"), "the page before the connection");
    app.press("cmd-t");
    assert!(app.shown_in(("context", 0_usize)).contains(warning));
    app.click(("context", 0_usize));
    assert!(app.shown_cluster().contains(warning));
}

#[gpui_kit::test]
fn a_verified_connection_shows_no_warning(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let warning = "does not verify the server";
    assert!(!app.shown_in(("context", 0_usize)).contains(warning));
    app.open("staging");
    assert!(!app.shown_cluster().contains(warning));
}

#[gpui_kit::test]
fn the_open_contexts_return_without_a_connection(cx: &mut TestAppContext) {
    let engine = InventedEngine::default();
    let contexts = engine.contexts(&[]).remove(0).contexts.unwrap();
    let values = Values {
        tabs: vec![contexts[1].id(), "a removed context".to_owned()],
        ..Values::default()
    };
    let mut app = TestApp::with_values(engine, values, cx);
    assert!(app.read(|model| matches!(model.connection(), Connection::Off)));
    app.click("connect");
    assert!(app.read(|model| model.api().is_some()));
    assert!(app.engine.production.is_protected());
}

#[gpui_kit::test]
fn a_failed_connection_names_the_next_step(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("lab");
    assert!(app.read(|model| matches!(model.connection(), Connection::Failed(_))));
    assert!(app.has("copy-sign-in"));
    app.click("copy-sign-in");
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("aws sso login"));
}

#[gpui_kit::test]
fn the_keys_show_the_places(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    for (key, kind) in [
        ("cmd-2", "Pod"),
        ("cmd-3", "Deployment"),
        ("cmd-4", "Service"),
        ("cmd-5", "Node"),
    ] {
        app.press(key);
        assert_eq!(app.place(), Place::Kind(resource(kind)));
    }
    app.press("cmd-6");
    assert_eq!(app.place(), Place::Releases);
    app.press("cmd-1");
    assert_eq!(app.place(), Place::Attention);
}

#[gpui_kit::test]
fn the_keys_change_the_cluster(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.open("production");
    let name = |app: &TestApp<'_>| app.read(|model| model.context().name.clone());
    assert_eq!(name(&app), "production");
    app.press("ctrl-tab");
    assert_eq!(name(&app), "staging");
    app.press("ctrl-shift-tab");
    assert_eq!(name(&app), "production");
}

#[gpui_kit::test]
fn a_protected_context_needs_its_name(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    app.click("protection");
    app.input("prod");
    app.press("enter");
    assert!(app.read(|model| model.unlocked_until().is_none()));
    app.input("uction");
    app.press("enter");
    assert!(app.read(|model| model.unlocked_until().is_some()));
    app.wait(Duration::from_secs(1));
    app.click("protection");
    assert!(app.read(|model| model.unlocked_until().is_none()));
}

#[gpui_kit::test]
fn return_on_the_button_that_cancels_keeps_the_protection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    app.click("protection");
    // The name is correct, so Return outside of the buttons would allow the changes.
    app.input("production");
    app.press("tab");
    assert!(app.has_focus("keep-protection"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("keep-protection"));
    assert!(app.read(|model| model.unlocked_until().is_none()));
}

#[gpui_kit::test]
fn the_settings_remove_a_protection_only_with_the_name(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    let production = app.context("production");
    let is_protected = |app: &mut TestApp<'_>| {
        app.cx
            .update(|cx| Settings::get(cx).is_protected(&production))
    };
    app.press("cmd-,");
    app.click_name("Connections");
    app.click(("protected", 1_usize));
    assert!(is_protected(&mut app));
    app.input("staging");
    app.press("enter");
    assert!(is_protected(&mut app));
    app.click("keep-protection");
    app.wait(Duration::from_secs(1));
    assert!(is_protected(&mut app));
    app.click(("protected", 1_usize));
    app.input("production");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!is_protected(&mut app));
    assert!(!app.engine.production.is_protected());
    // A new protection needs no name. The settings are still open.
    app.click(("protected", 1_usize));
    assert!(is_protected(&mut app));
    assert!(app.engine.production.is_protected());
}

impl TestApp<'_> {
    /// Allows changes with the name of the context.
    fn unlock(&mut self) {
        let name = self.read(|model| model.context().name.clone());
        self.click("protection");
        self.input(&name);
        self.press("enter");
        self.wait(Duration::from_secs(1));
        assert!(self.read(|model| model.unlocked_until().is_some()));
    }

    /// Lets the time for changes end while no timer runs, such as during the sleep of
    /// the Mac.
    fn sleep(&mut self) {
        self.model(|model, _| model.end_unlock_time());
    }
}

#[gpui_kit::test]
fn the_protection_returns_during_the_sleep_of_the_mac(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    app.unlock();
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    assert!(app.has("perform"));
    app.sleep();
    app.press("enter");
    app.click("perform");
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    assert!(!app.has("perform"));
    assert!(app.engine.production.calls().is_empty());
    // The connection refuses changes too.
    app.wait(UNLOCK_CHECK_INTERVAL);
    assert!(app.engine.production.is_protected());
}

#[gpui_kit::test]
fn the_connection_knows_the_end_of_the_permission(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    assert_eq!(app.engine.production.allowed_until(), None);
    app.unlock();
    let end = app.read(ClusterModel::unlocked_until);
    assert!(end.is_some());
    assert_eq!(app.engine.production.allowed_until(), end);
    // A new connection gets the same end.
    app.model(ClusterModel::connect);
    assert_eq!(app.engine.production.allowed_until(), end);
    app.click("protection");
    assert_eq!(app.engine.production.allowed_until(), None);
    assert!(app.engine.production.is_protected());
}

#[gpui_kit::test]
fn no_shell_starts_again_after_the_sleep_of_the_mac(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    app.unlock();
    let name = app.engine.production.pod_name("web").unwrap();
    app.show_tab(app.object("Pod", &name), DetailTab::Shell);
    app.click("open-shell");
    app.press("ctrl-d");
    app.wait(Duration::from_secs(1));
    app.sleep();
    app.click("start-shell-again");
    let calls = app.engine.production.calls();
    let shells = calls.iter().filter(|call| call.starts_with("shell"));
    assert_eq!(shells.count(), 1);
}

#[gpui_kit::test]
fn an_unreadable_protection_protects_the_cluster(cx: &mut TestAppContext) {
    for text in [
        r#"{"contexts":{"staging@https://192.168.4.10:6443":{"is_protected":"no"}}}"#,
        "{",
    ] {
        let values = Values::read(text, |_| {});
        let mut app = TestApp::with_values(InventedEngine::default(), values, cx);
        app.open("staging");
        assert!(app.engine.staging.is_protected());
        app.press("cmd-3");
        app.press("down");
        app.press("cmd-backspace");
        app.press("tab");
        app.press("enter");
        assert!(!app.has("perform"));
        assert!(app.calls().is_empty());
    }
}

#[gpui_kit::test]
fn the_palette_finds_a_type(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-k");
    app.input("configmap");
    app.press("enter");
    assert_eq!(app.place(), Place::Kind(resource("ConfigMap")));
}

#[gpui_kit::test]
fn a_selected_row_shows_its_details(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-3");
    app.press("down");
    let selected = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            let details = cluster.details()?.read(cx);
            Some(details.object().name().to_owned())
        })
    };
    let first = selected(&app).unwrap();
    app.press("down");
    assert_ne!(selected(&app).unwrap(), first);
    app.press("alt-cmd-0");
    assert_eq!(selected(&app), None);
    // The details stay hidden until the user asks for them.
    app.press("up");
    assert_eq!(selected(&app), None);
    app.press("enter");
    assert_eq!(selected(&app), Some(first));
}

#[gpui_kit::test]
fn the_search_and_the_states_filter_a_list(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-2");
    let shown = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            let list = cluster.list().unwrap().read(cx);
            list.shown_names()
        })
    };
    let all = shown(&app).len();
    app.press("cmd-f");
    app.input("app=api");
    let found = shown(&app);
    assert!(!found.is_empty() && found.len() < all);
    assert!(found.iter().all(|name| name.starts_with("api-")));
    app.press("escape");
    assert_eq!(shown(&app).len(), all);
    app.click("failing");
    assert!(shown(&app).len() < all);
    app.click("failing");
    assert_eq!(shown(&app).len(), all);
}

#[gpui_kit::test]
fn a_list_follows_the_cluster(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-3");
    let names = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            cluster.list().unwrap().read(cx).shown_names()
        })
    };
    let before = names(&app);
    app.engine.staging.remove("Deployment", "shop", &before[0]);
    app.cx.run_until_parked();
    assert_eq!(names(&app), before[1..]);
}

#[gpui_kit::test]
fn a_type_without_a_permission_explains_itself(cx: &mut TestAppContext) {
    let engine = InventedEngine::default();
    engine.staging.forbid("Secret");
    let mut app = TestApp::with(engine, cx);
    app.open("staging");
    app.show(Destination::Kind(resource("Secret")));
    assert!(app.has("retry-list"));
}

#[gpui_kit::test]
fn the_app_always_names_the_types_that_it_cannot_read(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.staging.forbid("Secret");
    app.open("staging");
    assert!(app.shown_in("attention-title").contains("problems in shop"));
    assert!(app.shown_in("unreadable-kinds").contains("Secrets"));
    // The note stays without a problem, too.
    app.model(|model, cx| {
        model.set_namespaces(Namespaces::Some(vec!["empty".to_owned()]), cx);
    });
    app.wait(Duration::from_secs(2));
    assert!(!app.has("attention-title"));
    assert!(app.shown_in("unreadable-kinds").contains("Secrets"));
    assert_eq!(app.shown_in("empty-title"), "No known problem");
}

#[gpui_kit::test]
fn all_namespaces_have_small_letters_in_a_sentence(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.model(|model, cx| model.set_namespaces(Namespaces::All, cx));
    app.wait(Duration::from_secs(2));
    let title = app.shown_in("attention-title");
    assert!(title.contains("in all namespaces"), "{title}");
    app.engine.staging.forbid("ConfigMap");
    app.show(Destination::Kind(resource("ConfigMap")));
    let title = app.shown_in("empty-title");
    assert!(title.ends_with("in all namespaces"), "{title}");
}

#[gpui_kit::test]
fn the_problems_stay_during_an_interruption(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let problems = |app: &TestApp<'_>| {
        app.read(|model| {
            let items = model.insight().items().iter();
            let items = items.map(|item| (item.finding.key.clone(), item.resolved_at.is_some()));
            items.collect::<Vec<_>>()
        })
    };
    let before = problems(&app);
    assert!(!before.is_empty());
    assert!(app.shown_cluster().contains("connected"));
    assert!(!app.has("reconnect"));
    app.engine.staging.interrupt();
    app.wait(Duration::from_secs(2));
    assert_eq!(problems(&app), before);
    assert!(app.has("reconnect"));
    assert!(app.shown_cluster().contains("not live"));
    app.engine.staging.restore();
    app.wait(Duration::from_secs(2));
    assert!(!app.has("reconnect"));
    assert!(!app.shown_cluster().contains("not live"));
    // The app explains the objects again after the interruption.
    app.engine.staging.remove("Service", "shop", "search");
    app.wait(Duration::from_secs(2));
    assert!(problems(&app).iter().any(|(_, is_resolved)| *is_resolved));
}

#[gpui_kit::test]
fn an_unreadable_cluster_has_no_healthy_state(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.staging.interrupt();
    app.open("staging");
    app.wait(Duration::from_secs(2));
    assert!(app.has("reconnect"));
    assert!(app.read(|model| !model.insight().is_ready()));
    app.engine.staging.restore();
    app.wait(Duration::from_secs(2));
    assert!(app.read(|model| model.insight().is_ready()));
}

#[gpui_kit::test]
fn the_app_does_not_guess_the_users_of_an_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let explanation = |app: &TestApp<'_>, kind: &str, name: &str| {
        let object = app.object(kind, name);
        app.read(|model| Proposals::new(model).delete(&[object]).explanation)
    };
    app.open("staging");
    let known = explanation(&app, "ConfigMap", "api-settings");
    assert!(known.contains("pods use it"), "{known}");
    app.engine.staging.interrupt();
    app.wait(Duration::from_secs(2));
    let unknown = explanation(&app, "ConfigMap", "api-settings");
    assert!(unknown.contains("cannot read all pods"), "{unknown}");
    app.engine.staging.restore();

    app.engine.production.forbid("Pod");
    app.open("production");
    let unknown = explanation(&app, "ConfigMap", "api-settings");
    assert!(unknown.contains("cannot read all pods"), "{unknown}");
    let unknown = explanation(&app, "Deployment", "web");
    assert!(!unknown.contains("no pods"), "{unknown}");
}

#[gpui_kit::test]
fn a_link_of_the_chain_opens_the_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.click("chain-0-0");
    let object = app.cluster().read_with(app.cx, |cluster, cx| {
        cluster.details().unwrap().read(cx).object().clone()
    });
    let subject = app.read(|model| model.insight().items()[0].finding.subject.clone());
    assert_eq!(object.name(), subject.name);
}

#[gpui_kit::test]
fn the_relations_lead_to_other_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let api = ObjectRef::new(resource("Deployment"), Some("shop"), "api");
    app.show(Destination::Object(api, DetailTab::Relations));
    // The second row contains the replica set.
    app.click("node-1-0");
    let object = app.cluster().read_with(app.cx, |cluster, cx| {
        cluster.details().unwrap().read(cx).object().clone()
    });
    assert_eq!(object.resource.kind, "ReplicaSet");
}

impl TestApp<'_> {
    /// Clicks beside a dialog while the work in the background waits.
    fn click_backdrop(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let place = point(px(8.), px(450.));
                window.drag(place, place, cx);
            })
            .unwrap();
    }

    /// Returns the accessible name of an element.
    fn shown_in(&mut self, id: impl Into<ElementId>) -> String {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).label().unwrap_or_default().to_owned()
            })
            .unwrap()
    }

    /// Returns the accessible description of an element.
    fn described_in(&mut self, id: impl Into<ElementId>) -> String {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).description().unwrap_or_default().to_owned()
            })
            .unwrap()
    }

    fn object(&self, kind: &str, name: &str) -> ObjectRef {
        ObjectRef::new(resource(kind), Some("shop"), name)
    }

    fn pod(&self, app: &str) -> ObjectRef {
        self.object("Pod", &self.engine.staging.pod_name(app).unwrap())
    }

    fn show_tab(&mut self, object: ObjectRef, tab: DetailTab) {
        self.show(Destination::Object(object, tab));
    }
}

#[gpui_kit::test]
fn a_log_moves_to_the_bottom_and_stays_there(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-3");
    app.show_tab(app.object("Deployment", "web"), DetailTab::Logs);
    assert!(app.has("log"));
    app.click("keep-log");
    assert!(app.has(("close-dock-tab", 0_usize)));
    app.press("cmd-2");
    assert!(app.has("log"));
    app.press("ctrl-`");
    assert!(!app.has("log"));
    app.press("ctrl-`");
    assert!(app.has("log"));
    app.click(("close-dock-tab", 0_usize));
    assert!(!app.has("log"));
}

#[gpui_kit::test]
fn the_search_finds_lines_of_a_log(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.object("Deployment", "web"), DetailTab::Logs);
    app.click("keep-log");
    app.press("cmd-f");
    app.input("502");
    let state = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            cluster.kept_log(cx).unwrap().read(cx).search_state()
        })
    };
    let (position, found, shown) = state(&app);
    assert!(found > 1 && shown > found);
    // The search starts at the newest line.
    assert_eq!(position, Some(found - 1));
    app.press("cmd-g");
    assert_eq!(state(&app).0, Some(0));
    app.press("shift-cmd-g");
    assert_eq!(state(&app).0, Some(found - 1));
    app.click("filter-lines");
    assert_eq!(state(&app).2, found);
    app.press("escape");
    assert_eq!(state(&app), (None, 0, shown));
}

/// The bar of the ready pods in the details of a workload.
#[derive(Debug, PartialEq)]
struct ReadyBar {
    role: Role,
    name: String,
    percent: f64,
    color: Hsla,
}

impl TestApp<'_> {
    /// Changes the pods of the Deployment `search`, and returns the bar in its details.
    fn ready_bar(&mut self, ready: u32, wanted: u32) -> ReadyBar {
        let mut search = self.json("Deployment", "search");
        search["spec"]["replicas"] = wanted.into();
        search["status"]["readyReplicas"] = ready.into();
        self.engine.staging.put(search);
        self.cx.run_until_parked();
        self.show_tab(self.object("Deployment", "search"), DetailTab::Overview);
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let bar = window.find("ready-pods");
                let bounds = bar.bounds().scale(window.scale_factor());
                let quads = window.painted_quads();
                // The amount is above the track.
                let amount = quads.iter().rfind(|quad| {
                    quad.bounds.origin == bounds.origin
                        && quad.bounds.size.height == bounds.size.height
                });
                ReadyBar {
                    role: bar.role().unwrap(),
                    name: bar.label().unwrap_or_default().to_owned(),
                    percent: bar.numeric_value().unwrap(),
                    color: amount.unwrap().background.as_solid().unwrap(),
                }
            })
            .unwrap()
    }
}

#[gpui_kit::test]
fn the_bar_of_the_pods_has_the_color_of_the_state(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let colors = |app: &mut TestApp<'_>| {
        app.cx
            .update(|cx| [Health::Good, Health::Pending].map(|health| health_color(health, cx)))
    };
    let [good, pending] = colors(&mut app);
    assert_ne!(good, pending);
    let bar = |percent, color| ReadyBar {
        role: Role::ProgressIndicator,
        name: "Ready pods".to_owned(),
        percent,
        color,
    };
    assert_eq!(app.ready_bar(2, 2), bar(100., good));
    assert_eq!(app.ready_bar(1, 2), bar(50., pending));
    // The share is above the limit that makes the bar of the use yellow.
    assert_eq!(app.ready_bar(10, 10), bar(100., good));
    // A cluster stops the additional pods after a smaller number.
    assert_eq!(app.ready_bar(3, 2), bar(100., good));
}

#[gpui_kit::test]
fn the_details_show_the_history_of_the_use(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let pod = app.pod("web");
    app.show_tab(pod.clone(), DetailTab::Overview);
    assert!(!app.has("cpu-history"));
    let note = app.shown_in("usage-note");
    assert!(note.contains("the second measurement"), "{note}");
    app.wait(Duration::from_secs(31));
    app.wait(Duration::from_secs(31));
    assert!(!app.has("usage-note"));
    assert_eq!(app.shown_in("cpu-history"), "CPU");
    let cpu = app.described_in("cpu-history");
    assert!(cpu.contains(" now, "), "{cpu}");
    assert!(cpu.ends_with(" in 1 minute"), "{cpu}");
    assert!(app.described_in("memory-history").contains(" MiB"));
    app.show_tab(app.object("Node", "node-a"), DetailTab::Overview);
    let cpu = app.described_in("cpu-history");
    assert_eq!(cpu, "1.35 now, 1.15 to 1.35 in 1 minute");

    // The history stays, and the reason for the missing values appears.
    app.engine.staging.forbid("PodMetrics");
    app.wait(Duration::from_secs(31));
    app.show_tab(pod, DetailTab::Overview);
    let cpu = app.described_in("cpu-history");
    assert!(cpu.contains(" last, ") && !cpu.contains(" now"), "{cpu}");
    let note = app.shown_in("usage-note");
    assert!(note.contains("Install metrics-server"), "{note}");
}

#[gpui_kit::test]
fn a_shell_receives_the_keys(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.pod("web"), DetailTab::Shell);
    app.click("open-shell");
    assert!(app.has("shell"));
    assert!(
        app.engine
            .staging
            .calls()
            .iter()
            .any(|call| call.starts_with("shell web-"))
    );
    app.input("date");
    app.wait(Duration::from_secs(1));
    let text = |app: &TestApp<'_>| {
        app.cluster()
            .read_with(app.cx, |cluster, cx| cluster.shell_text(cx).unwrap())
    };
    assert!(text(&app).contains("/app $ date"));
    // The key removes the output above the prompt, and does not open the palette.
    app.press("cmd-k");
    app.wait(Duration::from_secs(1));
    assert!(!text(&app).contains("features.yaml"));
}

#[gpui_kit::test]
fn the_option_key_of_an_open_shell_follows_the_settings(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.pod("web"), DetailTab::Shell);
    app.click("open-shell");
    app.wait(Duration::from_secs(1));
    // The invented shell shows the characters that it receives.
    let prompt = |app: &mut TestApp<'_>| {
        app.press("alt-5->[");
        app.wait(Duration::from_secs(1));
        let text = app
            .cluster()
            .read_with(app.cx, |cluster, cx| cluster.shell_text(cx).unwrap());
        text.trim_end().ends_with('[')
    };
    assert!(!prompt(&mut app));
    app.cx
        .update(|cx| Settings::update(cx, |values| values.option_types_symbols = true));
    app.cx.run_until_parked();
    assert!(prompt(&mut app));

    app.press("cmd-,");
    app.click_name("Meta");
    assert!(!app.cx.read(|cx| Settings::get(cx).option_types_symbols));
}

#[gpui_kit::test]
fn a_protected_cluster_opens_no_shell(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    let name = app.engine.production.pod_name("web").unwrap();
    app.show_tab(app.object("Pod", &name), DetailTab::Shell);
    app.click("open-shell");
    assert!(!app.has("shell"));
    assert!(
        app.engine
            .production
            .calls()
            .iter()
            .all(|call| !call.starts_with("shell"))
    );
}

#[gpui_kit::test]
fn a_forwarded_port_can_start_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Port(app.object("Service", "web")));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.has(("stop-port", 0_usize)));
    let saved = app.cx.read(|cx| Settings::get(cx).forwards.clone());
    assert_eq!(saved.len(), 1);
    app.click(("stop-port", 0_usize));
    app.click(("start-port", 0_usize));
    let forwards = |app: &TestApp<'_>| {
        let calls = app.engine.staging.calls();
        calls
            .iter()
            .filter(|call| call.starts_with("forward"))
            .count()
    };
    assert_eq!(forwards(&app), 2);
    app.click(("remove-port", 0_usize));
    assert!(app.cx.read(|cx| Settings::get(cx).forwards.is_empty()));
}

#[gpui_kit::test]
fn return_on_the_button_that_cancels_opens_no_port(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Port(app.object("Service", "web")));
    for _ in 0..10 {
        if app.has_focus("cancel-forward") {
            break;
        }
        app.press("tab");
    }
    assert!(app.has_focus("cancel-forward"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("cancel-forward"));
    assert!(
        app.engine
            .staging
            .calls()
            .iter()
            .all(|call| !call.starts_with("forward"))
    );
}

impl TestApp<'_> {
    fn calls(&self) -> Vec<String> {
        self.engine.staging.calls()
    }

    fn comparison(&self) -> Option<Comparison> {
        self.cluster()
            .read_with(self.cx, |cluster, cx| cluster.comparison(cx).cloned())
    }

    fn json(&self, kind: &str, name: &str) -> serde_json::Value {
        self.engine.staging.json(kind, name).unwrap()
    }

    fn run(&mut self, command: ObjectCommand, object: ObjectRef) {
        self.run_all(command, &[object]);
    }

    fn run_all(&mut self, command: ObjectCommand, objects: &[ObjectRef]) {
        let model = self
            .cluster()
            .read_with(self.cx, |cluster, _| cluster.model().clone());
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                command.run(&model, objects, window, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_change_happens_only_after_the_review(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Restart, app.object("Deployment", "web"));
    assert!(app.has("perform"));
    assert!(app.calls().iter().all(|call| !call.starts_with("restart")));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    assert_eq!(app.calls().last().unwrap(), "restart deployment/web");
}

#[gpui_kit::test]
fn the_first_key_does_not_perform_a_change_without_an_undo(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let commands = [
        (ObjectCommand::Restart, app.object("Deployment", "web")),
        (
            ObjectCommand::RunNow,
            app.object("CronJob", "nightly-report"),
        ),
        (
            ObjectCommand::RunAgain,
            app.object("Job", "nightly-report-29411"),
        ),
    ];
    for (command, object) in commands {
        app.run(command, object.clone());
        assert!(app.has_focus("cancel-change"), "{command:?}");
        app.press("enter");
        app.wait(Duration::from_secs(1));
        assert!(!app.has("perform"));
        assert!(app.calls().is_empty(), "{command:?}");
        // Return works after the user selected the button.
        app.run(command, object);
        app.press("tab");
        assert!(app.has_focus("perform"));
        app.press("enter");
        app.wait(Duration::from_secs(1));
        assert_eq!(app.calls().len(), 1, "{command:?}");
        app.engine.staging.forget_calls();
    }
    // The app can undo this change, so Return performs it.
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["schedulable node-a false"]);
}

#[gpui_kit::test]
fn a_dangerous_change_needs_its_button(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-3");
    app.press("down");
    app.press("cmd-backspace");
    // The first focus is on the button that cancels.
    assert!(app.has_focus("cancel-change"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    assert!(app.engine.staging.json("Deployment", "api").is_some());
    app.press("cmd-backspace");
    app.press("tab");
    assert!(app.has_focus("perform"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.engine.staging.json("Deployment", "api").is_none());
}

#[gpui_kit::test]
fn return_on_the_button_that_cancels_changes_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Restart, app.object("Deployment", "web"));
    for _ in 0..10 {
        if app.has_focus("cancel-change") {
            break;
        }
        app.press("tab");
    }
    assert!(app.has_focus("cancel-change"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    assert!(app.calls().iter().all(|call| !call.starts_with("restart")));
}

#[gpui_kit::test]
fn two_contexts_have_different_deployments(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Comparison(None));
    // The app connects to the other context only after the user asks for it.
    assert!(app.engine.production.calls().is_empty());
    app.click("start-comparison");
    let result = app.comparison().unwrap();
    assert_eq!(result.only_left, ["cart", "search"]);
    let names: Vec<_> = result.different.iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["api", "checkout", "web"]);
    assert_eq!(result.equal, 1);
    // The other part is below the open objects.
    for index in 0..3_usize {
        app.click(("different", index));
    }
    app.click(("only-left", 0_usize));
    let details = app.cluster().read_with(app.cx, |cluster, cx| {
        cluster.details().unwrap().read(cx).object().clone()
    });
    assert_eq!(details.name(), "cart");
}

#[gpui_kit::test]
fn a_held_key_opens_a_part_only_once(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Comparison(None));
    app.click("start-comparison");
    let part = ("different", 0_usize);
    let is_open = |app: &mut TestApp| {
        app.cx
            .update_window(app.window, |_, window, cx| {
                window.render_frame(cx);
                window.find(part).expanded()
            })
            .unwrap()
    };
    // The page shows the fields of a few different objects at once.
    assert_eq!(is_open(&mut app), Some(true));
    app.click(part);
    assert_eq!(is_open(&mut app), Some(false));
    app.focus_by_tab(part);
    for key in ["enter", "space"] {
        let was_open = is_open(&mut app);
        app.press_long(key);
        assert_ne!(is_open(&mut app), was_open, "{key}");
        assert!(app.has_focus(part), "{key}");
    }
}

#[gpui_kit::test]
fn a_comparison_of_a_secret_hides_its_values(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(
        ObjectCommand::Compare,
        app.object("Secret", "api-credentials"),
    );
    app.click("start-comparison");
    let result = app.comparison().unwrap();
    assert_eq!(result.equal + result.different.len(), 1);
    let (_, fields) = &result.different[0];
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].left, Side::Hidden);
    assert_eq!(fields[0].right, Side::Hidden);
}

#[gpui_kit::test]
fn a_release_returns_to_an_earlier_revision(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-6");
    app.press("down");
    app.press("down");
    app.press("end");
    // The tab with the history.
    app.click(3_usize);
    // The last release has the revision 4.
    app.click(("changes", 3_u32));
    app.click(("roll-back", 3_u32));
    // The first key goes to the button that cancels.
    assert!(app.has_focus("cancel-change"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().is_empty());
    app.click(("roll-back", 3_u32));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["helm rollback search 3"]);
    app.click("uninstall");
    // The first key goes to the button that cancels.
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    assert!(!app.calls().contains(&"helm uninstall search".to_owned()));
    // The button that opened the first dialog does not exist any more. The keys must
    // still work.
    app.press("escape");
    assert!(!app.has("uninstall"));
}

impl TestApp<'_> {
    /// Opens the dialog for a new revision of the release `search`, and enters the
    /// location of its chart.
    fn open_upgrade(&mut self, location: &str) {
        self.open("staging");
        self.press("cmd-6");
        self.press("end");
        self.click("upgrade");
        self.input(location);
    }
}

#[gpui_kit::test]
fn an_upgrade_shows_its_differences_first(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_upgrade("https://charts.example.com");
    // The version is after the button for a folder.
    app.press("tab");
    app.press("tab");
    app.press("cmd-a");
    app.input("2.2.0");
    app.press("tab");
    app.press("cmd-a");
    app.input("replicaCount: 9\n");
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    assert!(app.has("differences"));
    let text = app.shown_in("explanation");
    assert!(
        text.starts_with("Helm replaces search 2.1.0 with search 2.2.0, and creates revision 5."),
        "{text}"
    );
    assert!(
        text.ends_with("the hooks of the chart: Job/migrate."),
        "{text}"
    );
    // The first key goes to the button that cancels, and the values stay.
    assert!(app.has_focus("cancel-change"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().is_empty());
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["helm upgrade search 2.2.0"]);
    let upgrade = app.engine.staging.upgrades().remove(0);
    assert_eq!(upgrade.location.to_string(), "https://charts.example.com");
    assert_eq!(upgrade.version.as_deref(), Some("2.2.0"));
    assert_eq!(upgrade.values, "replicaCount: 9\n");
    assert!(!app.has("review-upgrade"));

    // The next upgrade starts with the same location.
    app.click("upgrade");
    app.press("tab");
    app.press("tab");
    app.press("cmd-a");
    app.press("backspace");
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    // An empty version selects the newest one.
    assert_eq!(app.calls()[1..], ["helm upgrade search 30.0.0"]);
    let id = app.context("staging").id();
    let charts = app
        .cx
        .update(|cx| Settings::get(cx).contexts[&id].charts.clone());
    assert_eq!(charts["secret/shop/search"], "https://charts.example.com");
}

#[gpui_kit::test]
fn a_stop_ends_the_review_and_the_upgrade(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_upgrade("https://charts.example.com");
    app.click_during_work("review-upgrade");
    app.click_during_work("cancel-upgrade");
    app.wait(Duration::from_secs(1));
    // The fields stay for another attempt.
    assert!(!app.has("perform"));
    assert!(!app.has("upgrade-problem"));
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    app.click_during_work("perform");
    app.click_during_work("cancel-change");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().is_empty());
    // The dialog stays, so the user can try again.
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 1);
    assert!(!app.has("review-upgrade"));
}

#[gpui_kit::test]
fn a_stopped_upgrade_ends_before_the_app(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_upgrade("https://charts.example.com");
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    app.click_during_work("perform");
    assert!(!app.has("stopping"));
    app.click_during_work("cancel-change");
    // Helm still stores the state of the release.
    let text = app.shown_in("stopping");
    assert!(text.contains("at most 10 seconds"), "{text}");
    assert!(app.has_focus("cancel-change"));
    app.press_during_work("enter");
    app.press_during_work("escape");
    assert!(app.has("stopping"), "the dialog stays open");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("stopping"));
    assert!(app.has("review-error"));

    app.click_during_work("perform");
    app.click_during_work("cancel-change");
    let question = app.quit_question();
    assert!(!question.can_quit());
    app.click_during_work("leave");
    assert!(app.is_closed());
    assert!(!question.can_quit(), "the change did not end");
    app.cx.run_until_parked();
    assert!(question.can_quit());
}

#[gpui_kit::test]
fn an_upgrade_explains_its_problems(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_upgrade("charts/web");
    app.press("enter");
    let problem = app.shown_in("upgrade-problem");
    assert!(problem.contains("starts with https://"), "{problem}");
    app.press("cmd-a");
    app.input("/charts/web");
    let error = Error::NotPossible("Error: path \"/charts/web\" not found".to_owned());
    app.engine
        .staging
        .fail("preview helm upgrade search", error);
    app.press("enter");
    app.wait(Duration::from_secs(1));
    let problem = app.shown_in("upgrade-problem");
    assert!(problem.contains("not found"), "{problem}");
    // The app remembers only a location with a chart.
    let id = app.context("staging").id();
    let has_charts = app.cx.update(|cx| {
        let context = Settings::get(cx).contexts.get(&id);
        context.is_some_and(|context| !context.charts.is_empty())
    });
    assert!(!has_charts);
    // A folder has no field for the version, so the next field contains the values.
    app.press("tab");
    app.press("tab");
    app.input("a: 1\n");
    app.click("cancel-upgrade");
    assert!(app.has("stay"));
    app.click("leave");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("review-upgrade"));
}

impl TestApp<'_> {
    /// Returns the content of the first cell of a release for VoiceOver.
    fn release_name(&mut self, row: usize) -> String {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let row = window.within(("release", row));
                let cells = row.find_all_by_role(Role::Cell);
                cells[0].label().unwrap_or_default().to_owned()
            })
            .unwrap()
    }
}

#[gpui_kit::test]
fn the_releases_of_both_stores_are_in_the_list(cx: &mut TestAppContext) {
    let open = |forbidden: Option<&'static str>, cx: &mut TestAppContext| {
        let mut app = TestApp::new(cx);
        if let Some(kind) = forbidden {
            app.engine.staging.forbid(kind);
        }
        // An empty list selects all namespaces.
        let id = app.context("staging").id();
        app.cx.update(|cx| {
            Settings::update(cx, |values| {
                values.context(&id).namespaces = Some(Vec::new());
            });
        });
        app.open("staging");
        app.press("cmd-6");
        let mut shown = Vec::new();
        while app.has(("release", shown.len())) {
            shown.push(app.release_name(shown.len()));
        }
        let hidden = app
            .has("hidden-releases")
            .then(|| app.shown_in("hidden-releases"));
        (shown, hidden)
    };
    let (shown, hidden) = open(None, cx);
    assert_eq!(
        shown,
        ["ledger", "rates", "edge-proxy", "orders-db", "search"]
    );
    assert_eq!(hidden, None);
    // The releases of the other store stay visible.
    let (shown, hidden) = open(Some("Secret"), cx);
    assert_eq!(shown, ["rates"]);
    let hidden = hidden.unwrap();
    assert!(
        hidden.starts_with("You cannot read the releases in Secrets. "),
        "{hidden}"
    );
    let (shown, hidden) = open(Some("ConfigMap"), cx);
    assert_eq!(shown, ["ledger", "edge-proxy", "orders-db", "search"]);
    assert!(hidden.unwrap().contains("in ConfigMaps"));
}

#[gpui_kit::test]
fn the_releases_with_one_name_are_separate(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.staging.copy_release("search");
    // The last row is the release in the ConfigMaps.
    app.open_upgrade("https://charts.example.com");
    let shown = [0, 1, 2, 3].map(|index| app.release_name(index));
    assert_eq!(
        shown,
        [
            "edge-proxy",
            "orders-db",
            "search, Secrets",
            "search, ConfigMaps"
        ]
    );
    app.click("review-upgrade");
    app.wait(Duration::from_secs(1));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    let id = app.context("staging").id();
    let charts = app
        .cx
        .update(|cx| Settings::get(cx).contexts[&id].charts.clone());
    let keys: Vec<&str> = charts.keys().map(String::as_str).collect();
    assert_eq!(keys, ["configmap/shop/search"]);
}

#[gpui_kit::test]
fn a_click_before_the_drawing_of_the_releases_shows_the_visible_release(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-6");
    let shown = [0, 1, 2].map(|index| app.release_name(index));
    assert_eq!(shown, ["edge-proxy", "orders-db", "search"]);
    let page = app
        .cluster()
        .read_with(app.cx, |cluster, _| cluster.releases().unwrap().clone());
    let mut releases = app.read(|model| {
        let api = model.api().unwrap();
        api.releases(model.namespaces(), &Control::default())
            .unwrap()
    });
    releases
        .releases
        .retain(|release| release.name != "edge-proxy");
    app.act(|window, cx| {
        window.render_frame(cx);
        let position = window.find(("release", 1_usize)).bounds().center();
        page.update(cx, |page, cx| page.receive(Ok(releases), cx));
        click_without_drawing(position, MouseButton::Left, window, cx);
    });
    let details = page.read_with(app.cx, |page, cx| page.shown_release(cx));
    assert_eq!(details.as_deref(), Some("orders-db"));
    assert_eq!(app.release_name(0), "orders-db");
    // The open details follow the next reading.
    app.press("down");
    let details = page.read_with(app.cx, |page, cx| page.shown_release(cx));
    assert_eq!(details.as_deref(), Some("search"));
    page.update(app.cx, |page, cx| page.receive(Ok(Releases::default()), cx));
    app.cx.run_until_parked();
    let details = page.read_with(app.cx, |page, cx| page.shown_release(cx));
    assert_eq!(details, None);
}

#[gpui_kit::test]
fn a_protected_cluster_keeps_its_releases(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    app.press("cmd-6");
    app.press("down");
    app.click("uninstall");
    assert!(!app.has("perform"));
    app.click("upgrade");
    assert!(!app.has("review-upgrade"));
}

#[gpui_kit::test]
fn a_log_tells_that_older_lines_are_missing(cx: &mut TestAppContext) {
    let logs = |log_lines: u32, cx: &mut TestAppContext| {
        let values = Values {
            log_lines,
            ..Values::default()
        };
        let mut app = TestApp::with_values(InventedEngine::default(), values, cx);
        app.open("staging");
        app.show_tab(app.object("Deployment", "web"), DetailTab::Logs);
        assert!(app.has("log"));
        app.has("missing-lines")
    };
    assert!(!logs(5_000, cx));
    assert!(logs(10, cx));
}

#[gpui_kit::test]
fn a_permission_in_one_namespace_does_not_decide_for_all(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.staging.forbid_in("shop", "Deployment");
    app.engine.staging.forbid_in("shop", "Pod");
    app.engine.staging.forbid_in("shop", "Node");
    app.open("staging");
    app.run(ObjectCommand::Delete, app.object("Deployment", "web"));
    assert!(!app.has("perform"));
    // The pods of a node are in all namespaces.
    let node = || ObjectRef::new(resource("Node"), None, "node-a");
    app.run(ObjectCommand::Drain, node());
    assert!(app.has("perform"));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    // A node has no namespace, so the permission is the same everywhere.
    app.run(ObjectCommand::Cordon, node());
    assert!(!app.has("perform"));

    app.model(|model, cx| model.set_namespaces(Namespaces::All, cx));
    app.run(ObjectCommand::Cordon, node());
    assert!(!app.has("perform"));
    app.run(ObjectCommand::Delete, app.object("Deployment", "web"));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["delete deployment/web"]);
}

#[gpui_kit::test]
fn a_drain_selects_the_button_that_cancels(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Drain, app.object("Node", "node-a"));
    assert!(app.has_focus("cancel-change"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().iter().all(|call| !call.starts_with("drain")));
}

#[gpui_kit::test]
fn a_running_drain_accepts_no_other_answers(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.add_local_data();
    app.run(ObjectCommand::Drain, app.object("Node", "node-a"));
    app.click("delete-local-data");
    app.click_during_work("perform");
    // The same answers after two changes would allow a second drain.
    app.click_during_work("delete-local-data");
    app.click_during_work("delete-local-data");
    app.click_during_work("perform");
    app.wait(Duration::from_secs(1));
    let calls = app.calls();
    let drains = calls.iter().filter(|call| call.starts_with("drain"));
    assert_eq!(drains.count(), 1);
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn a_running_change_keeps_its_number_of_pods(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Scale, app.object("Deployment", "web"));
    app.press("cmd-a");
    app.input("4");
    app.wait(Duration::from_secs(1));
    app.press_during_work("enter");
    app.press_during_work("backspace");
    app.press_during_work("9");
    app.press_during_work("enter");
    // The button still stops the change.
    app.click_during_work("cancel-change");
    app.wait(Duration::from_secs(1));
    assert!(app.calls().iter().all(|call| !call.starts_with("scale")));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().last().unwrap(), "scale deployment/web to 4");
}

#[gpui_kit::test]
fn a_running_change_keeps_its_dialog(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    app.press_during_work("enter");
    app.press_during_work("escape");
    app.click_backdrop();
    // The button still stops the change.
    app.click_during_work("cancel-change");
    app.wait(Duration::from_secs(1));
    assert!(app.has("perform"));
    assert!(app.calls().is_empty());
    // The change does not run any more, so the key closes the dialog.
    app.press("escape");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    app.click_backdrop();
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    assert!(app.calls().is_empty());
}

#[gpui_kit::test]
fn the_number_of_pods_changes_and_returns(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Scale, app.object("Deployment", "web"));
    app.press("cmd-a");
    app.input("4");
    app.wait(Duration::from_secs(1));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 4);
    app.click("undo");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.json("Deployment", "web")["spec"]["replicas"], 6);
}

#[gpui_kit::test]
fn a_protected_cluster_refuses_every_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("production");
    let model = app
        .cluster()
        .read_with(app.cx, |cluster, _| cluster.model().clone());
    // The command does not even show the dialog.
    app.run(ObjectCommand::Restart, app.object("Deployment", "web"));
    assert!(!app.has("perform"));
    // A dialog that was open before the protection returned does nothing.
    app.cx
        .update_window(app.window, |_, window, cx| {
            let proposal = Proposals::new(model.read(cx)).set_schedulable("node-a", false);
            review::open(&model, proposal, window, cx);
        })
        .unwrap();
    app.press("enter");
    app.click("perform");
    assert!(app.has("perform"));
    assert!(app.engine.production.calls().is_empty());
}

#[gpui_kit::test]
fn a_namespace_needs_its_name(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let shop = ObjectRef::new(resource("Namespace"), None, "shop");
    app.run(ObjectCommand::Delete, shop);
    app.click("perform");
    assert!(app.calls().iter().all(|call| !call.starts_with("delete")));
    app.input("shop");
    app.click("perform");
    assert!(
        app.calls()
            .iter()
            .any(|call| call.starts_with("delete namespace"))
    );
}

#[gpui_kit::test]
fn only_one_namespace_goes_at_a_time(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Kind(resource("Namespace")));
    app.press("cmd-a");
    app.press("cmd-backspace");
    assert!(!app.has("perform"));
    // The app explains the refusal.
    assert!(app.has("notification"));
    app.press("tab");
    app.press("enter");
    assert!(app.calls().iter().all(|call| !call.starts_with("delete")));
    // The Tab key moves the focus from the message back to the window.
    app.press("tab");
    let types = [
        resource("Namespace"),
        ResourceType::cluster_wide(
            "apiextensions.k8s.io",
            "v1",
            "CustomResourceDefinition",
            "customresourcedefinitions",
        ),
    ];
    for resource in types {
        let objects = ["a", "b"].map(|name| ObjectRef::new(resource.clone(), None, name));
        let obstacle = |objects: &[ObjectRef]| {
            app.cluster().read_with(app.cx, |cluster, cx| {
                ObjectCommand::Delete.obstacle(objects, cluster.model().read(cx), cx)
            })
        };
        assert!(obstacle(&objects).is_some());
        assert!(obstacle(&objects[..1]).is_none());
    }
    // Other types have no such limit.
    app.press("cmd-2");
    app.press("cmd-a");
    app.press("cmd-backspace");
    assert!(app.has("perform"));
}

impl TestApp<'_> {
    /// Opens the dialog for the deletion of three deployments, and confirms it.
    /// Returns the text of the dialog for new YAML.
    fn manifest_text(&self) -> String {
        self.shell.read_with(self.cx, |shell, cx| {
            let dialog = shell.manifest.as_ref().and_then(|dialog| dialog.upgrade());
            dialog.unwrap().read(cx).text(cx)
        })
    }

    /// Clicks the offer to create the deleted objects again, and checks their names.
    fn create_again(&mut self, deleted: &[&str], others: &[&str]) {
        self.click("create-again");
        let text = self.manifest_text();
        let has = |name: &&&str| text.contains(&format!("\n  name: {name}\n"));
        assert!(deleted.iter().all(|name| has(&name)), "{text}");
        assert!(!others.iter().any(|name| has(&name)), "{text}");
    }

    fn delete_three(&mut self) {
        let objects = ["api", "web", "cart"].map(|name| self.object("Deployment", name));
        self.run_all(ObjectCommand::Delete, &objects);
        self.click("perform");
        self.wait(Duration::from_secs(1));
    }
}

#[gpui_kit::test]
fn a_deleted_object_can_be_created_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = [("Secret", "api-credentials"), ("ConfigMap", "api-settings")];
    let before = names.map(|(kind, name)| app.json(kind, name));
    let objects = names.map(|(kind, name)| app.object(kind, name));
    app.run_all(ObjectCommand::Delete, &objects);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(
        app.engine
            .staging
            .json("Secret", "api-credentials")
            .is_none()
    );

    app.click("create-again");
    let shown = app.manifest_text();
    assert!(shown.contains("name: api-credentials") && shown.contains("name: api-settings"));
    assert!(
        !shown.contains("resourceVersion") && !shown.contains("uid"),
        "{shown}"
    );
    // The text hides the values of the Secret.
    for value in before[0]["data"].as_object().unwrap().values() {
        assert!(!shown.contains(value.as_str().unwrap()), "{shown}");
    }
    // The text is the last copy, so the app does not drop it without a question.
    app.click("cancel-manifest");
    app.click("stay");
    app.wait(Duration::from_secs(1));

    // Nothing changes before the review.
    assert!(
        app.engine
            .staging
            .json("ConfigMap", "api-settings")
            .is_none()
    );
    let owner = |name: &str| Owner {
        api_version: "apps/v1".to_owned(),
        kind: "ReplicaSet".to_owned(),
        name: name.to_owned(),
        uid: name.to_owned(),
        is_controller: true,
    };
    let staging = app.engine.staging.clone();
    staging.add_notice(Notice::LostOwner {
        object: "api-settings".to_owned(),
        owner: owner("old"),
    });
    staging.add_notice(Notice::Controlled {
        object: "api-credentials".to_owned(),
        owner: owner("api"),
    });
    staging.add_notice(Notice::UnknownOwner {
        object: "api-credentials".to_owned(),
        owner: owner("other"),
        error: Error::Forbidden("replicasets is forbidden".to_owned()),
    });
    staging.forget_calls();
    app.click("review-manifest");
    app.wait(Duration::from_secs(1));
    let notices = app.shown_in("review-notices");
    for text in [
        "api-settings: The owner ReplicaSet old does not exist",
        "The ReplicaSet api can replace the deleted object itself",
        "whether the owner ReplicaSet other exists",
        "replicasets is forbidden",
    ] {
        assert!(notices.contains(text), "{notices}");
    }
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(staging.previews(), ["create 2 objects again"]);
    assert_eq!(app.calls(), ["create 2 objects again"]);
    for ((kind, name), before) in names.into_iter().zip(before) {
        assert_eq!(app.json(kind, name)["data"], before["data"], "{name}");
    }
}

#[gpui_kit::test]
fn a_hidden_value_does_not_reach_the_cluster(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.open_manifest();
    app.input("{apiVersion: v1, kind: Secret, metadata: {name: other}, data: {token: (hidden)}}");
    app.click("review-manifest");
    assert!(!app.has("perform"));
    let problem = app.shown_in("manifest-problem");
    assert!(problem.contains("a hidden value"), "{problem}");
}

#[gpui_kit::test]
fn an_object_can_change_while_the_cluster_deletes_it(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let staging = app.engine.staging.clone();
    staging.add_notice(Notice::Ending(app.object("ConfigMap", "api-settings")));
    app.open_manifest();
    app.input(EDITED);
    app.click("review-manifest");
    app.wait(Duration::from_secs(1));
    let notices = app.shown_in("review-notices");
    assert!(
        notices.contains("already deletes the ConfigMap api-settings"),
        "{notices}"
    );
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["apply 1 objects"]);
}

#[gpui_kit::test]
fn a_renamed_key_of_a_secret_needs_its_value(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let secret = app.object("Secret", "api-credentials");
    let before = app.json("Secret", "api-credentials");
    let namespace = secret.namespace().unwrap().to_owned();
    let renamed = |part: &str| {
        format!(
            "{{apiVersion: v1, kind: Secret, metadata: {{name: api-credentials, namespace: \
             {namespace}}}, {part}: {{renamed: (hidden)}}}}"
        )
    };
    app.show(Destination::Kind(resource("Secret")));
    app.show_tab(secret.clone(), DetailTab::Yaml);
    app.click("edit-yaml");
    for part in ["data", "stringData"] {
        app.press("cmd-a");
        app.input(&renamed(part));
        app.click("review-yaml");
        assert!(!app.has("perform"));
        let problem = app.shown_in("yaml-problem");
        assert!(problem.contains("a hidden value"), "{problem}");
    }
    assert_eq!(app.json("Secret", "api-credentials"), before);
    app.click("cancel-edit");
    app.click("leave");

    app.run(ObjectCommand::Delete, secret);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    app.click("create-again");
    for part in ["data", "stringData"] {
        app.press("cmd-a");
        app.input(&renamed(part));
        app.click("review-manifest");
        assert!(!app.has("perform"));
        let problem = app.shown_in("manifest-problem");
        assert!(problem.contains("a hidden value"), "{problem}");
    }
}

#[gpui_kit::test]
fn another_attempt_deletes_only_the_remaining_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let refused = Error::Invalid("a webhook refuses the deletion".to_owned());
    app.engine.staging.fail("delete deployment/web", refused);
    app.delete_three();
    // The failure of one object does not affect the others.
    assert_eq!(
        app.calls(),
        [
            "delete deployment/api",
            "delete deployment/web",
            "delete deployment/cart",
        ]
    );
    assert!(
        app.shown_in("review-failure")
            .starts_with("2 of 3 objects changed")
    );
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["delete deployment/web"]);
    assert!(!app.has("perform"));
    app.create_again(&["api", "web", "cart"], &[]);
}

#[gpui_kit::test]
fn a_canceled_deletion_offers_the_deleted_objects(cx: &mut TestAppContext) {
    for closes_with_key in [false, true] {
        let mut app = TestApp::new(cx);
        app.open("staging");
        let refused = Error::Invalid("a webhook refuses the deletion".to_owned());
        app.engine.staging.fail("delete deployment/web", refused);
        app.delete_three();
        assert!(!app.has("create-again"));
        if closes_with_key {
            app.press("escape");
        } else {
            app.click("cancel-change");
        }
        app.wait(Duration::from_secs(1));
        app.create_again(&["api", "cart"], &["web"]);
    }
}

#[gpui_kit::test]
fn a_canceled_deletion_without_effect_offers_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let refused = Error::Invalid("a webhook refuses the deletion".to_owned());
    app.engine.staging.fail("delete deployment/web", refused);
    app.run(ObjectCommand::Delete, app.object("Deployment", "web"));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("create-again"));
    app.run(ObjectCommand::Delete, app.object("Deployment", "web"));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("create-again"));
}

#[gpui_kit::test]
fn a_deletion_with_an_unknown_result_offers_its_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let objects = ["api", "web", "cart"].map(|name| app.object("Deployment", name));
    app.run_all(ObjectCommand::Delete, &objects);
    let staging = &app.engine.staging;
    staging.fail("delete deployment/web", lost_answer());
    let down = Error::Unreachable {
        server: "https://192.168.4.10:6443".to_owned(),
        message: "the network is down".to_owned(),
    };
    staging.fail("preview delete deployment/web", down);
    app.click("perform");
    app.wait(Duration::from_secs(1));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    app.create_again(&["api", "web"], &["cart"]);
}

/// The error of a change whose answer never arrived.
fn lost_answer() -> Error {
    Error::Unconfirmed(Box::new(Error::Canceled))
}

#[gpui_kit::test]
fn a_change_without_an_answer_can_be_in_effect(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine
        .staging
        .fail("scale deployment/web to 5", lost_answer());
    app.run(ObjectCommand::Scale, app.object("Deployment", "web"));
    app.press("cmd-a");
    app.input("5");
    app.wait(Duration::from_secs(1));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["scale deployment/web to 5"]);
    let reason = app.shown_in("review-error");
    assert!(reason.contains("The change can be in effect"), "{reason}");
    assert!(reason.contains("Check the present state"), "{reason}");
}

#[gpui_kit::test]
fn an_object_without_an_answer_is_read_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine
        .staging
        .fail("delete deployment/web", lost_answer());
    app.delete_three();
    // The other objects wait until the user knows the state.
    assert_eq!(
        app.calls(),
        ["delete deployment/api", "delete deployment/web"]
    );
    let reason = app.shown_in("review-failure");
    assert!(reason.contains("The change can be in effect"), "{reason}");
    // The deletion was in effect, so only one object is left.
    assert!(reason.contains("2 of 3 objects changed"), "{reason}");
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["delete deployment/cart"]);
    app.create_again(&["api", "web", "cart"], &[]);
}

#[gpui_kit::test]
fn a_single_deletion_without_an_answer_can_be_created_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine
        .staging
        .fail("delete deployment/web", lost_answer());
    app.run(ObjectCommand::Delete, app.object("Deployment", "web"));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
    app.create_again(&["web"], &[]);
}

#[gpui_kit::test]
fn the_releases_are_read_again_without_an_answer(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-6");
    app.press("end");
    app.click(3_usize);
    app.click(("changes", 3_u32));
    app.click(("roll-back", 3_u32));
    app.engine
        .staging
        .fail("helm rollback search 3", lost_answer());
    // The next reading of the releases fails, so the page shows that it happened.
    app.engine.staging.forbid("Secret");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    let reason = app.shown_in("review-error");
    assert!(reason.contains("The change can be in effect"), "{reason}");
    assert!(!app.has("uninstall"));
}

#[gpui_kit::test]
fn a_lost_connection_ends_the_deletion_of_several_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let lost = Error::Unreachable {
        server: "https://192.168.4.10:6443".to_owned(),
        message: "the network is down".to_owned(),
    };
    app.engine.staging.fail("delete deployment/web", lost);
    app.delete_three();
    assert_eq!(
        app.calls(),
        ["delete deployment/api", "delete deployment/web",]
    );
    assert!(
        app.shown_in("review-failure")
            .starts_with("1 of 3 objects changed")
    );
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(
        app.calls(),
        ["delete deployment/web", "delete deployment/cart",]
    );
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn an_object_that_disappeared_does_not_block_the_others(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let objects = ["api-settings", "web-settings"].map(|name| app.object("ConfigMap", name));
    app.run_all(ObjectCommand::Delete, &objects);
    app.engine
        .staging
        .remove("ConfigMap", "shop", "api-settings");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(
        app.engine
            .staging
            .json("ConfigMap", "web-settings")
            .is_none()
    );
    // Nothing remains to delete.
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn another_attempt_to_undo_changes_only_the_remaining_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let names = ["api-settings", "web-settings"];
    let objects = names.map(|name| {
        let mut json = app.json("ConfigMap", name);
        json["data"]["region"] = "us-east".into();
        Object::new(json).unwrap()
    });
    let before = names.map(|name| app.json("ConfigMap", name)["data"].clone());
    let model = app
        .cluster()
        .read_with(app.cx, |cluster, _| cluster.model().clone());
    app.cx
        .update_window(app.window, |_, window, cx| {
            let proposal = Proposals::new(model.read(cx)).apply(objects.to_vec(), false);
            review::open(&model, proposal, window, cx);
        })
        .unwrap();
    app.cx.run_until_parked();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    app.engine.staging.forget_calls();
    let refused = Error::Invalid("a webhook refuses the change".to_owned());
    app.engine
        .staging
        .fail("edit configmap/api-settings", refused);
    app.click("undo");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls().len(), 2);
    app.engine.staging.forget_calls();
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), ["edit configmap/api-settings"]);
    let after = names.map(|name| app.json("ConfigMap", name)["data"].clone());
    assert_eq!(after, before);
}

#[gpui_kit::test]
fn the_yaml_changes_after_the_review(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.object("ConfigMap", "api-settings"), DetailTab::Yaml);
    app.click("edit-yaml");
    app.press("cmd-a");
    app.input("no: object");
    app.click("review-yaml");
    assert!(!app.has("perform"));
    app.press("cmd-a");
    app.input(
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: api-settings, namespace: shop}\n\
         data: {region: eu-west}\n",
    );
    app.click("review-yaml");
    assert!(app.has("perform"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(
        app.json("ConfigMap", "api-settings")["data"]["region"],
        "eu-west"
    );
    // The view shows the text of the cluster again.
    assert!(app.has("edit-yaml"));
}

/// The YAML that the user writes in the tests.
const EDITED: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata: \
    {name: api-settings, namespace: shop}\ndata: {region: eu-west}\n";

impl TestApp<'_> {
    /// Opens a config map from its list, and writes other YAML.
    fn edit_yaml(&mut self) {
        self.show(Destination::Kind(resource("ConfigMap")));
        self.show_tab(self.object("ConfigMap", "api-settings"), DetailTab::Yaml);
        self.click("edit-yaml");
        self.press("cmd-a");
        self.input(EDITED);
    }

    /// Returns the name of the object in the details.
    fn shown_details(&self) -> Option<String> {
        self.cluster().read_with(self.cx, |cluster, cx| {
            Some(cluster.details()?.read(cx).object().name().to_owned())
        })
    }

    /// Answers the question about the edited YAML with "Keep editing", and checks that
    /// the text is still there.
    fn keep_editing(&mut self) {
        assert!(self.has_focus("stay"));
        self.press("enter");
        self.wait(Duration::from_secs(1));
        assert!(!self.has("stay"));
        assert_eq!(self.shown_details().as_deref(), Some("api-settings"));
        assert!(self.has("review-yaml"));
        self.click("review-yaml");
        assert!(self.has("perform"));
        self.click("cancel-change");
        self.wait(Duration::from_secs(1));
        assert!(self.has("review-yaml"));
    }
}

#[gpui_kit::test]
fn another_place_does_not_discard_the_edited_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    let config_maps = Place::Kind(resource("ConfigMap"));
    app.press("cmd-2");
    app.keep_editing();
    assert_eq!(app.place(), config_maps);
    app.press("alt-cmd-0");
    app.keep_editing();
    app.click("close-details");
    app.keep_editing();
    app.click("cancel-edit");
    app.keep_editing();
    app.show_tab(app.object("Deployment", "web"), DetailTab::Overview);
    app.keep_editing();
    app.press("cmd-2");
    app.click("leave");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.place(), Place::Kind(resource("Pod")));
    assert_eq!(app.shown_details(), None);
    assert!(app.calls().is_empty());
}

#[gpui_kit::test]
fn another_row_does_not_discard_the_edited_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.engine.staging.put(serde_json::json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {"name": "another", "namespace": "shop", "uid": "another"},
    }));
    app.edit_yaml();
    let selected = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            let selected = cluster.list().unwrap().read(cx).selected(cx);
            selected.first().map(|object| object.name().to_owned())
        })
    };
    app.press("escape");
    app.press("home");
    app.keep_editing();
    // The row and the details show the same object again.
    assert_eq!(selected(&app).as_deref(), Some("api-settings"));
}

#[gpui_kit::test]
fn a_new_selection_of_namespaces_keeps_the_edited_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    app.model(|model, cx| model.set_namespaces(Namespaces::All, cx));
    assert!(app.has("review-yaml"));
    app.click("review-yaml");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert_eq!(
        app.json("ConfigMap", "api-settings")["data"]["region"],
        "eu-west"
    );
}

#[gpui_kit::test]
fn a_closed_tab_does_not_discard_the_edited_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    app.click(("close-cluster", 0_usize));
    app.keep_editing();
    app.click(("close-cluster", 0_usize));
    app.click("leave");
    app.wait(Duration::from_secs(1));
    let count = app.shell.read_with(app.cx, |shell, _| shell.tabs.len());
    assert_eq!(count, 0);
}

#[gpui_kit::test]
fn unchanged_yaml_closes_without_a_question(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.object("ConfigMap", "api-settings"), DetailTab::Yaml);
    app.click("edit-yaml");
    app.click("cancel-edit");
    assert!(app.has("edit-yaml"));
    app.click("edit-yaml");
    app.press("cmd-2");
    assert_eq!(app.place(), Place::Kind(resource("Pod")));
}

#[gpui_kit::test]
fn a_canceled_review_returns_to_the_new_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.open_manifest();
    app.press("escape");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("review-manifest"));
    app.open_manifest();
    app.input(EDITED);
    app.click("review-manifest");
    assert!(app.has("perform"));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    // The text is still there.
    app.press("escape");
    assert!(app.has_focus("stay"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("cancel-manifest");
    app.click("stay");
    app.wait(Duration::from_secs(1));
    app.click("review-manifest");
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("review-manifest"));
    assert_eq!(
        app.json("ConfigMap", "api-settings")["data"]["region"],
        "eu-west"
    );
    app.open_manifest();
    app.input(EDITED);
    app.click("cancel-manifest");
    app.click("leave");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("review-manifest"));
}

#[gpui_kit::test]
fn the_return_key_keeps_the_new_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.open_manifest();
    app.input("kind: ConfigMap");
    app.focus_dialog();
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.has("review-manifest"));
    app.click("cancel-manifest");
    assert!(app.has("stay"), "the text is still there");
}

impl TestApp<'_> {
    fn open_manifest(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_action(Box::new(ApplyManifest), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_secret_shows_its_value_only_while_the_button_is_down(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.object("Secret", "api-credentials"), DetailTab::Overview);
    let shown = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            let details = cluster.details().unwrap().read(cx);
            details.shown_value().map(str::to_owned)
        })
    };
    assert_eq!(shown(&app), None);
    let mut center = Default::default();
    app.act(|window, cx| {
        window.render_frame(cx);
        center = window.find(("show-value", 0_usize)).bounds().center();
        window.pointer_down(center, MouseButton::Left, cx);
    });
    assert!(shown(&app).is_some());
    app.act(|window, cx| window.pointer_up(center, MouseButton::Left, cx));
    assert_eq!(shown(&app), None);
}

#[gpui_kit::test]
fn a_copy_button_copies_a_command_that_changed_after_the_last_copy(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.pod("api"), DetailTab::Shell);
    let copied = |app: &mut TestApp<'_>| {
        app.click("copy-exec");
        let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
        copied.unwrap()
    };
    let first = copied(&mut app);
    app.click_name("Program");
    app.input("zsh");
    let second = copied(&mut app);
    assert_ne!(first, second);
    assert!(second.contains("zsh"), "{second}");
}

#[gpui_kit::test]
fn a_drained_node_shows_its_progress(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let node = ObjectRef::new(resource("Node"), None, "node-a");
    app.run(ObjectCommand::Drain, node);
    for name in ["delete-local-data", "delete-unmanaged"] {
        if app.has(name) {
            app.click(name);
        }
    }
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(
        app.calls()
            .iter()
            .any(|call| call.starts_with("drain node-a"))
    );
    assert!(!app.has("perform"));
}

impl TestApp<'_> {
    /// Returns the question that AppKit asks before the app quits.
    fn quit_question(&mut self) -> QuitQuestion {
        let question = QuitQuestion::default();
        let (window, shell) = (self.window, self.shell.clone());
        self.cx.update(|cx| question.follow(window, &shell, cx));
        question
    }

    fn is_closed(&self) -> bool {
        self.cx.windows().is_empty()
    }

    /// Checks that no way to close the app loses the work, and that the user can still
    /// decide to quit.
    fn refuse_to_quit(&mut self, reason: &str) {
        let question = self.quit_question();
        assert!(!question.can_quit());
        assert!(!question.can_quit(), "the question stays open");
        assert!(self.has_focus("stay"));
        assert!(self.shown_in("leave-reason").contains(reason));
        self.press_during_work("enter");
        assert!(!self.is_closed());

        let mut window = VisualTestContext::from_window(self.window, self.cx);
        assert!(!window.simulate_close(), "the button of the window asks");
        self.click_during_work("leave");
        assert!(self.is_closed());
        assert!(question.can_quit(), "the app must not ask a closed window");
    }
}

#[gpui_kit::test]
fn the_app_quits_at_once_without_unfinished_work(cx: &mut TestAppContext) {
    assert!(QuitQuestion::default().can_quit(), "there is no window");
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.press("cmd-2");
    let question = app.quit_question();
    assert!(question.can_quit());
    assert!(VisualTestContext::from_window(app.window, app.cx).simulate_close());
    app.press_during_work("cmd-w");
    assert!(app.is_closed());
}

#[gpui_kit::test]
fn the_app_asks_before_it_ends_a_running_change(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.run(ObjectCommand::Cordon, app.object("Node", "node-a"));
    app.click_during_work("perform");
    app.refuse_to_quit("A change of staging");
}

#[gpui_kit::test]
fn the_app_asks_before_it_discards_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    // The question names the work in all tabs.
    app.open("production");
    app.refuse_to_quit("staging");
}

#[gpui_kit::test]
fn the_app_asks_before_it_discards_new_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.open_manifest();
    app.input(EDITED);
    app.refuse_to_quit("staging");
}

#[gpui_kit::test]
fn the_app_asks_before_it_ends_a_shell(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let name = app.engine.staging.pod_name("web").unwrap();
    app.show_tab(app.object("Pod", &name), DetailTab::Shell);
    app.click("open-shell");
    app.press("cmd-w");
    assert!(app.has_focus("stay"));
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.refuse_to_quit("1 open shell");
}

#[gpui_kit::test]
fn an_ended_shell_does_not_delay_the_end(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let name = app.engine.staging.pod_name("web").unwrap();
    app.show_tab(app.object("Pod", &name), DetailTab::Shell);
    app.click("open-shell");
    app.press("ctrl-d");
    app.wait(Duration::from_secs(1));
    assert!(app.quit_question().can_quit());
}

#[test]
fn the_delegate_of_gpui_accepts_the_question() {
    assert!(wheelhouse_macos::ask_before_quit(|| true));
}
