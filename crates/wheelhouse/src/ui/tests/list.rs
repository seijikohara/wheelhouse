//! Tests of the table with the objects of a type.

use gpui_kit::{ClipboardItem, Modifiers};
use serde_json::json;

use super::*;

impl TestApp<'_> {
    /// Adds a ConfigMap to the namespace that the app shows.
    fn add_config_map(&mut self, name: &str) {
        self.engine.staging.put(json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": name, "namespace": "shop", "uid": name},
        }));
        self.cx.run_until_parked();
    }

    fn remove_config_map(&mut self, name: &str) {
        self.engine.staging.remove("ConfigMap", "shop", name);
        self.cx.run_until_parked();
    }

    /// Opens a list with `b`, `d`, and `f` as the first rows.
    fn open_config_maps(&mut self) {
        self.open("staging");
        for name in self.shown_config_maps() {
            self.remove_config_map(&name);
        }
        for name in ["b", "d", "f"] {
            self.add_config_map(name);
        }
        self.show(Destination::Kind(resource("ConfigMap")));
        // The keys reach the list only with the focus.
        self.press("escape");
        self.click(("column", 0_usize));
        assert_eq!(self.shown_names(), ["b", "d", "f"]);
    }

    fn shown_config_maps(&mut self) -> Vec<String> {
        self.show(Destination::Kind(resource("ConfigMap")));
        self.shown_names()
    }

    fn shown_names(&self) -> Vec<String> {
        self.cluster().read_with(self.cx, |cluster, cx| {
            cluster.list().unwrap().read(cx).shown_names()
        })
    }

    fn selected_names(&self) -> Vec<String> {
        self.cluster().read_with(self.cx, |cluster, cx| {
            let selected = cluster.list().unwrap().read(cx).selected(cx);
            let names = selected.iter().map(|object| object.name().to_owned());
            names.collect()
        })
    }

    /// Clicks a row while the user holds other keys.
    fn click_with(&mut self, row: usize, modifiers: Modifiers) {
        self.act(|window, cx| {
            window.render_frame(cx);
            window.click_with_modifiers(("row", row), modifiers, cx);
        });
    }

    fn open_menu(&mut self, row: usize) {
        self.act(|window, cx| {
            window.render_frame(cx);
            window.right_click(("row", row), cx);
            window.render_frame(cx);
            assert!(window.try_find_by_label("Delete…").is_some());
        });
    }
}

#[gpui_kit::test]
fn a_click_selects_in_the_way_of_the_finder(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(0, Modifiers::none());
    assert_eq!(app.selected_names(), ["b"]);
    app.click_with(2, Modifiers::shift());
    assert_eq!(app.selected_names(), ["b", "d", "f"]);
    app.click_with(1, Modifiers::command());
    assert_eq!(app.selected_names(), ["b", "f"]);
    app.click_with(1, Modifiers::none());
    assert_eq!(app.selected_names(), ["d"]);
}

#[gpui_kit::test]
fn the_keys_move_and_extend_the_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.press("down");
    assert_eq!(app.selected_names(), ["b"]);
    app.press("up");
    assert_eq!(app.selected_names(), ["b"], "the selection does not wrap");
    app.press("shift-down");
    assert_eq!(app.selected_names(), ["b", "d"]);
    app.press("end");
    assert_eq!(app.selected_names(), ["f"]);
    app.press("home");
    assert_eq!(app.selected_names(), ["b"]);
    app.press("cmd-a");
    app.press("cmd-c");
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("b\nd\nf"));
}

#[gpui_kit::test]
fn an_update_keeps_the_selection_and_the_order(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click(("column", 0_usize));
    assert_eq!(app.shown_names(), ["f", "d", "b"]);
    app.click_with(1, Modifiers::none());
    app.add_config_map("e");
    assert_eq!(app.shown_names(), ["f", "e", "d", "b"]);
    assert_eq!(app.selected_names(), ["d"]);
    app.press("down");
    assert_eq!(app.selected_names(), ["b"]);
    app.press("cmd-r");
    assert_eq!(app.selected_names(), ["b"], "after the new reading");
}

#[gpui_kit::test]
fn a_removed_object_selects_no_other_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(1, Modifiers::none());
    app.remove_config_map("d");
    assert!(app.selected_names().is_empty());
    // Another object can have the same name.
    app.add_config_map("d");
    assert!(app.selected_names().is_empty());
    app.press("cmd-backspace");
    assert!(!app.has("perform"));
    app.press("down");
    assert_eq!(app.selected_names(), ["d"], "the same position");
}

#[gpui_kit::test]
fn all_rows_do_not_contain_a_new_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.press("down");
    app.press("cmd-a");
    assert_eq!(app.selected_names(), ["b", "d", "f"]);
    app.add_config_map("c");
    assert_eq!(app.selected_names(), ["b", "d", "f"]);
    app.press("cmd-f");
    app.input("d");
    app.press("enter");
    app.press("cmd-a");
    assert_eq!(app.selected_names(), ["d"]);
    app.press("escape");
    assert_eq!(app.shown_names(), ["b", "c", "d", "f"]);
    assert_eq!(app.selected_names(), ["d"], "the hidden rows stay out");
}

#[gpui_kit::test]
fn a_hidden_row_leaves_the_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.press("down");
    app.press("cmd-a");
    app.press("cmd-f");
    app.input("f");
    assert_eq!(app.selected_names(), ["f"]);
    app.press("escape");
    assert_eq!(app.selected_names(), ["f"]);
}

#[gpui_kit::test]
fn the_keys_of_an_open_menu_do_not_reach_the_list(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(0, Modifiers::none());
    app.cx
        .write_to_clipboard(ClipboardItem::new_string("before".to_owned()));
    app.open_menu(2);
    for key in ["cmd-c", "cmd-backspace", "cmd-down"] {
        app.press(key);
        assert!(!app.has("perform"), "{key} deletes the selected object");
    }
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("before"));
    for key in ["pagedown", "shift-down", "shift-end", "cmd-a"] {
        app.press(key);
        assert_eq!(app.selected_names(), ["b"], "{key} moves the selection");
    }
}

#[gpui_kit::test]
fn a_menu_belongs_to_its_row_during_an_update(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(0, Modifiers::none());
    app.open_menu(1);
    app.add_config_map("c");
    assert_eq!(app.shown_names(), ["b", "c", "d", "f"]);
    let marked = |app: &TestApp<'_>| {
        app.cluster().read_with(app.cx, |cluster, cx| {
            cluster.list().unwrap().read(cx).marked_row(cx)
        })
    };
    assert_eq!(marked(&app), Some(2));
    // The last command of the menu deletes.
    app.press("end");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.shown_names(), ["b", "c", "f"]);
    assert_eq!(app.selected_names(), ["b"]);
}

#[gpui_kit::test]
fn a_menu_on_the_selection_changes_all_selected_objects(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(0, Modifiers::none());
    app.click_with(1, Modifiers::shift());
    app.open_menu(1);
    // The last command of the menu deletes.
    app.press("end");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.shown_names(), ["f"]);
}

#[gpui_kit::test]
fn a_press_on_a_column_changes_the_order(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.add_config_map("a");
    assert_eq!(app.shown_names(), ["a", "b", "d", "f"]);
    assert!(app.shown_in(("column", 0_usize)).ends_with("ascending"));
    app.click(("column", 0_usize));
    assert_eq!(app.shown_names(), ["f", "d", "b", "a"]);
    assert!(app.shown_in(("column", 0_usize)).ends_with("descending"));
    app.click(("column", 0_usize));
    assert_eq!(app.shown_in(("column", 0_usize)), "Sort by Name");
}

#[gpui_kit::test]
fn the_keys_reach_a_list_whose_last_row_disappears(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(0, Modifiers::none());
    for name in ["b", "d", "f"] {
        app.remove_config_map(name);
    }
    assert!(app.shown_names().is_empty());
    app.has("window");
    app.add_config_map("new");
    app.press("down");
    assert_eq!(app.selected_names(), ["new"]);
    app.press("cmd-2");
    assert_eq!(app.place(), Place::Kind(resource("Pod")));
}

#[gpui_kit::test]
fn a_double_click_opens_the_details(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.press("down");
    app.press("alt-cmd-0");
    assert_eq!(app.shown_details(), None);
    app.act(|window, cx| {
        window.render_frame(cx);
        window.double_click(("row", 1_usize), cx);
    });
    assert_eq!(app.shown_details().as_deref(), Some("d"));
}
