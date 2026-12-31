//! Tests of the clusters in the title bar, the tabs at the bottom, and the buttons that
//! open a list.

use gpui_kit::{Bounds, Pixels, Role};

use super::*;

/// A tab with its name for VoiceOver.
struct Tab {
    label: String,
    bounds: Bounds<Pixels>,
    is_selected: bool,
    has_focus: bool,
}

impl TestApp<'_> {
    /// Returns the tabs in an area.
    fn tabs_in(&mut self, area: &'static str) -> Vec<Tab> {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let tabs = window.within(area).find_all_by_role(Role::Tab);
                tabs.iter()
                    .map(|tab| Tab {
                        label: tab.label().unwrap_or_default().to_owned(),
                        bounds: tab.bounds(),
                        is_selected: tab.selected() == Some(true),
                        has_focus: tab.focused() == Some(true),
                    })
                    .collect()
            })
            .unwrap()
    }

    fn cluster_names(&mut self) -> Vec<String> {
        let tabs = self.tabs_in("clusters");
        let name = |tab: &Tab| tab.label.split(',').next().unwrap().to_owned();
        tabs.iter().map(name).collect()
    }

    /// Returns the name of the first cluster for VoiceOver.
    pub(super) fn shown_cluster(&mut self) -> String {
        self.tabs_in("clusters").remove(0).label
    }

    fn selected_cluster(&mut self) -> Option<usize> {
        let tabs = self.tabs_in("clusters");
        tabs.iter().position(|tab| tab.is_selected)
    }

    fn focused_cluster(&mut self) -> Option<usize> {
        let tabs = self.tabs_in("clusters");
        tabs.iter().position(|tab| tab.has_focus)
    }

    fn click_cluster(&mut self, position: usize, button: MouseButton) {
        let center = self.tabs_in("clusters")[position].bounds.center();
        self.act(|window, cx| {
            window.pointer_down(center, button, cx);
            window.pointer_up(center, button, cx);
        });
    }
}

#[gpui_kit::test]
fn the_pointer_selects_and_closes_clusters(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    for name in ["staging", "production", "lab"] {
        app.open(name);
    }
    assert_eq!(app.cluster_names(), ["staging", "production", "lab"]);
    assert_eq!(app.selected_cluster(), Some(2));
    app.click_cluster(0, MouseButton::Left);
    assert_eq!(app.selected_cluster(), Some(0));
    // The button of a tab closes the tab without its selection.
    app.click(("close-cluster", 0_usize));
    assert_eq!(app.cluster_names(), ["production", "lab"]);
    // The middle button closes a tab, as in a browser.
    app.click_cluster(1, MouseButton::Middle);
    assert_eq!(app.cluster_names(), ["production"]);
    assert_eq!(app.selected_cluster(), Some(0));
    app.click_cluster(0, MouseButton::Middle);
    assert!(!app.has("clusters"));
}

#[gpui_kit::test]
fn the_keys_select_and_close_clusters(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    for name in ["staging", "production", "lab"] {
        app.open(name);
    }
    for _ in 0..100 {
        if app.focused_cluster().is_some() {
            break;
        }
        app.press("tab");
    }
    // The visible cluster is the only stop of the Tab key.
    assert_eq!(app.focused_cluster(), Some(2));
    app.press("right");
    assert_eq!(app.focused_cluster(), Some(0));
    assert_eq!(app.selected_cluster(), Some(2), "a move selects no cluster");
    app.press_long("enter");
    assert_eq!(app.selected_cluster(), Some(0));
    assert_eq!(app.focused_cluster(), None, "the page has the focus");
    assert!(app.shown_details().is_none(), "no repeat reaches the page");
    app.focus_by_tab(("close-cluster", 0_usize));
    app.press_long("enter");
    assert_eq!(app.cluster_names(), ["production", "lab"]);
    // The keys of the window still work.
    app.press("ctrl-tab");
    assert_eq!(app.selected_cluster(), Some(1));
}

#[gpui_kit::test]
fn a_new_cluster_is_visible_between_many_tabs(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.cx
        .simulate_window_resize(app.window, size(px(1_080.), px(640.)));
    for name in ["staging", "lab", "production"] {
        app.open(name);
    }
    let area = |app: &mut TestApp<'_>| {
        app.cx
            .update_window(app.window, |_, window, cx| {
                window.render_frame(cx);
                window.find("clusters").bounds()
            })
            .unwrap()
    };
    for _ in 0..3 {
        area(&mut app);
        app.cx.run_until_parked();
    }
    let area = area(&mut app);
    let last = app.tabs_in("clusters").pop().unwrap().bounds;
    assert!(
        last.right() <= area.right() + px(1.),
        "{last:?} in {area:?}"
    );
}

#[gpui_kit::test]
fn the_tabs_at_the_bottom_have_keys_and_buttons(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    for name in ["web", "api"] {
        app.show_tab(app.object("Deployment", name), DetailTab::Logs);
        app.click("keep-log");
    }
    let labels = |app: &mut TestApp<'_>| -> Vec<String> {
        let tabs = app.tabs_in("dock-tabs");
        tabs.into_iter().map(|tab| tab.label).collect()
    };
    assert_eq!(labels(&mut app), ["Log of web", "Log of api"]);
    app.click_name("Log of web");
    assert!(app.tabs_in("dock-tabs")[0].is_selected);
    app.focus_by_tab(("close-dock-tab", 1_usize));
    app.press_long("enter");
    assert_eq!(labels(&mut app), ["Log of web"]);
    assert!(app.tabs_in("dock-tabs")[0].is_selected);
    app.press("cmd-2");
    assert!(app.has("dock"));
}

#[gpui_kit::test]
fn a_held_key_opens_the_namespaces_once(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let namespaces = app.read(|model| model.namespaces().clone());
    for key in ["enter", "space"] {
        app.focus_by_tab("select-namespaces");
        app.press_long(key);
        let is_open = |app: &TestApp<'_>| {
            app.shell
                .read_with(app.cx, |shell, _| shell.namespaces.is_some())
        };
        assert!(is_open(&app), "{key}");
        assert_eq!(app.read(|model| model.namespaces().clone()), namespaces);
        app.press("escape");
        assert!(!is_open(&app), "{key}");
        assert!(app.has_focus("select-namespaces"), "{key}");
    }
}

#[gpui_kit::test]
fn a_held_key_performs_no_command_of_a_menu(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let web = app.object("Deployment", "web");
    app.show(Destination::Object(web.clone(), DetailTab::Overview));
    let has_menu = |app: &mut TestApp<'_>| {
        app.cx
            .update_window(app.window, |_, window, cx| {
                window.render_frame(cx);
                !window.find_all_by_role(Role::Menu).is_empty()
            })
            .unwrap()
    };
    for key in ["enter", "space"] {
        app.focus_by_tab("more-commands");
        app.press_long(key);
        assert!(has_menu(&mut app), "{key}");
        app.press("escape");
        assert!(!has_menu(&mut app), "{key}");
    }
}
