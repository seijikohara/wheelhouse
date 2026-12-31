//! Tests of the sidebar with the keys and the pointer.

use gpui_kit::{MouseButton, Role, test::TestQueryExt as _};

use super::*;

impl TestApp<'_> {
    /// Returns the names of the items in the sidebar.
    fn items(&mut self) -> Vec<String> {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let items = window.find_all_by_role(Role::TreeItem);
                items
                    .iter()
                    .filter_map(|item| item.label().map(str::to_owned))
                    .collect()
            })
            .unwrap()
    }

    /// Clicks an item in the sidebar.
    fn click_item(&mut self, name: &str) {
        self.act(|window, cx| {
            window.render_frame(cx);
            let center = window.find_by_label(name).bounds().center();
            window.pointer_down(center, MouseButton::Left, cx);
            window.pointer_up(center, MouseButton::Left, cx);
        });
    }

    fn kind(&self) -> Option<String> {
        match self.place() {
            Place::Kind(resource) => Some(resource.kind),
            _ => None,
        }
    }

    /// Moves the focus from the page to the sidebar.
    fn focus_sidebar(&mut self) {
        const MOST_STOPS: usize = 40;
        for _ in 0..MOST_STOPS {
            let has_focus = self
                .cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    let trees = window.find_all_by_role(Role::Tree);
                    trees.iter().any(|tree| tree.focused() == Some(true))
                })
                .unwrap();
            if has_focus {
                return;
            }
            self.press("shift-tab");
        }
        panic!("The Tab key does not reach the sidebar");
    }
}

#[gpui_kit::test]
fn the_arrow_keys_move_through_all_sections(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.focus_sidebar();
    // Three pages come before the first type.
    for _ in 0..3 {
        app.press("down");
    }
    assert_eq!(app.place(), Place::Attention, "a move opens no page");
    app.press("enter");
    assert_eq!(app.kind().as_deref(), Some("Pod"));
    // The sidebar keeps the focus, so the next key continues.
    app.press("down");
    app.press("space");
    assert_eq!(app.kind().as_deref(), Some("Deployment"));
    app.press("home");
    app.press("enter");
    assert_eq!(app.place(), Place::Attention);
}

#[gpui_kit::test]
fn a_held_key_in_the_sidebar_opens_only_the_page(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.focus_sidebar();
    for _ in 0..3 {
        app.press("down");
    }
    app.press_long("enter");
    assert_eq!(app.kind().as_deref(), Some("Pod"));
    let has_details = app
        .cluster()
        .read_with(app.cx, |cluster, _| cluster.details().is_some());
    assert!(!has_details, "no repeat reaches the list");
}

#[gpui_kit::test]
fn a_held_key_in_the_sidebar_keeps_the_question_about_changed_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    // The question returns the focus to the sidebar.
    app.click_item("Helm releases");
    app.click("stay");
    app.wait(Duration::from_secs(1));
    app.focus_sidebar();
    app.press_long("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.has("stay"), "the user can read the question");
    assert_eq!(app.kind().as_deref(), Some("ConfigMap"));
}

#[gpui_kit::test]
fn the_tab_key_leads_to_the_open_page(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.focus_sidebar();
    app.press("down");
    app.press("enter");
    assert_eq!(app.place(), Place::Releases);
    // Another part of the window changes the page.
    app.press("cmd-2");
    assert_eq!(app.kind().as_deref(), Some("Pod"));
    app.focus_sidebar();
    app.press("enter");
    assert_eq!(app.kind().as_deref(), Some("Pod"));
    app.press("down");
    app.press("enter");
    assert_eq!(app.kind().as_deref(), Some("Deployment"));
}

#[gpui_kit::test]
fn a_click_on_a_heading_closes_the_section(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let has_pods = |app: &mut TestApp<'_>| app.items().iter().any(|name| name.starts_with("Pods"));
    assert!(has_pods(&mut app));
    app.click("section-Workloads");
    assert!(!has_pods(&mut app));
    app.click("section-Workloads");
    assert!(has_pods(&mut app));
}

#[gpui_kit::test]
fn a_click_in_the_sidebar_gives_the_focus_to_the_page(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let deployments = app
        .items()
        .into_iter()
        .find(|name| name.starts_with("Deployments, "));
    app.click_item(&deployments.expect("the sidebar has the number of the Deployments"));
    assert_eq!(app.kind().as_deref(), Some("Deployment"));
    // The first row has no selection before the first key.
    app.press("down");
    app.press("enter");
    let details = app.cluster().read_with(app.cx, |cluster, cx| {
        cluster
            .details()
            .map(|details| details.read(cx).object().clone())
    });
    assert_eq!(details.unwrap().resource.kind, "Deployment");
}

#[gpui_kit::test]
fn the_sidebar_names_the_reason_for_a_type_without_permission(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.engine.staging.forbid("Secret");
    app.open("staging");
    let items = app.items();
    let secrets = items
        .iter()
        .find(|name| name.starts_with("Secrets"))
        .unwrap();
    assert!(secrets.contains("permission"), "{secrets}");
}
