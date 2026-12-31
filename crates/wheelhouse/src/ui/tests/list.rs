//! Tests of the table with the objects of a type.

use gpui_kit::{ClipboardItem, Modifiers};
use serde_json::json;
use wheelhouse_core::{ObjectKey, Row, Update, WatchState};

use super::*;
use crate::ui::pages::list::ListPage;

/// Returns an update without the ConfigMaps with these names.
fn removal(names: &[&str]) -> Update<Row> {
    let key = |name: &&str| ObjectKey {
        namespace: Some("shop".to_owned()),
        name: (*name).to_owned(),
    };
    Update {
        columns: None,
        changed: Vec::new(),
        removed: names.iter().map(key).collect(),
        state: WatchState::Live,
    }
}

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

    fn list(&self) -> Entity<ListPage> {
        self.cluster()
            .read_with(self.cx, |cluster, _| cluster.list().unwrap().clone())
    }

    /// Returns the number of the row with the open menu.
    fn marked_row(&self) -> Option<usize> {
        self.list()
            .read_with(self.cx, |list, cx| list.marked_row(cx))
    }

    /// Removes ConfigMaps, and clicks a row before the next drawing. The user still sees the
    /// earlier rows.
    fn click_before_drawing(&mut self, removed: &[&str], row: usize, button: MouseButton) {
        for name in removed {
            self.engine.staging.remove("ConfigMap", "shop", name);
        }
        let (list, update) = (self.list(), removal(removed));
        self.act(|window, cx| {
            window.render_frame(cx);
            let position = window.find(("row", row)).bounds().center();
            list.update(cx, |list, cx| list.apply(update, cx));
            click_without_drawing(position, button, window, cx);
        });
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
        });
        self.act(|window, cx| {
            window.render_frame(cx);
            assert!(!window.find_all_by_role(Role::MenuItem).is_empty());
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
    assert_eq!(app.marked_row(), Some(2));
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

#[gpui_kit::test]
fn a_click_before_the_drawing_of_an_update_selects_the_visible_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_before_drawing(&["b"], 1, MouseButton::Left);
    assert_eq!(app.shown_names(), ["d", "f"]);
    assert_eq!(app.selected_names(), ["d"]);
    assert_eq!(app.shown_details().as_deref(), Some("d"));
}

#[gpui_kit::test]
fn a_menu_before_the_drawing_of_an_update_belongs_to_the_visible_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_before_drawing(&["b"], 1, MouseButton::Right);
    assert_eq!(app.marked_row(), Some(0));
    // The last command of the menu deletes.
    app.press("end");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.shown_names(), ["f"]);
}

#[gpui_kit::test]
fn a_menu_on_a_selection_keeps_all_objects_before_the_drawing(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(1, Modifiers::none());
    app.click_with(2, Modifiers::shift());
    app.click_before_drawing(&["b"], 2, MouseButton::Right);
    app.press("end");
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("perform");
    app.wait(Duration::from_secs(1));
    assert!(app.shown_names().is_empty());
}

#[gpui_kit::test]
fn the_drawing_of_an_update_shows_the_new_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(1, Modifiers::none());
    let list = app.list();
    let selected = |window: &Window, count: usize| -> Vec<Option<bool>> {
        let rows = (0..count).map(|row| window.find(("row", row)).selected());
        rows.collect()
    };
    app.act(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            selected(window, 3),
            [Some(false), Some(true), Some(false)],
            "before the update"
        );
        list.update(cx, |list, cx| list.apply(removal(&["d"]), cx));
        window.render_frame(cx);
        assert!(window.try_find(("row", 2_usize)).is_none());
        assert_eq!(selected(window, 2), [Some(false), Some(false)]);
    });
    assert!(app.selected_names().is_empty());
    // The commands do not reach the removed object.
    app.press("cmd-backspace");
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn a_drawing_combines_all_updates_once(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show(Destination::Kind(resource("Pod")));
    let (list, cluster) = (app.list(), app.cluster());
    let count = |app: &TestApp<'_>| list.read_with(app.cx, |list, _| list.combinations);
    let before = count(&app);
    // A changed pod arrives as a row of the list, and as an object of the model.
    app.act(|_, cx| {
        let row = list.read(cx).shown_row(0);
        let update = Update {
            changed: vec![row],
            ..removal(&[])
        };
        list.update(cx, |list, cx| list.apply(update, cx));
        let model = cluster.read(cx).model().clone();
        model.update(cx, |_, cx| cx.notify());
    });
    assert_eq!(count(&app), before + 1);
    app.has("window");
    assert_eq!(count(&app), before + 1, "a drawing without an update");
}

#[gpui_kit::test]
fn a_change_of_the_user_contains_the_waiting_update(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    let list = app.list();
    let names = app.cx.update(|cx| {
        list.update(cx, |list, cx| {
            list.apply(removal(&["d"]), cx);
            assert_eq!(list.shown_names(), ["b", "d", "f"], "the visible rows");
            let key = list.shown_row(2).key.clone();
            list.select(&key, cx);
            list.shown_names()
        })
    });
    assert_eq!(names, ["b", "f"]);
    assert_eq!(app.selected_names(), ["f"]);
}

#[gpui_kit::test]
fn the_position_of_a_removed_object_follows_the_rows_above(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    for name in ["h", "j"] {
        app.add_config_map(name);
    }
    app.click_with(2, Modifiers::none());
    let list = app.list();
    for name in ["b", "f"] {
        app.engine.staging.remove("ConfigMap", "shop", name);
    }
    list.update(app.cx, |list, cx| list.apply(removal(&["b", "f"]), cx));
    assert!(app.selected_names().is_empty());
    for name in ["a", "c"] {
        app.add_config_map(name);
    }
    assert_eq!(app.shown_names(), ["a", "c", "d", "h", "j"]);
    app.press("down");
    assert_eq!(app.selected_names(), ["h"]);
}

#[gpui_kit::test]
fn an_object_that_disappears_during_an_interruption_leaves_the_selection(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.engine.staging.interrupt();
    app.cx.run_until_parked();
    app.click_with(1, Modifiers::none());
    assert_eq!(app.selected_names(), ["d"]);
    // The first update after the interruption has no longer the object.
    app.engine.staging.remove("ConfigMap", "shop", "d");
    let list = app.list();
    list.update(app.cx, |list, cx| list.apply(removal(&["d"]), cx));
    app.engine.staging.restore();
    app.cx.run_until_parked();
    app.add_config_map("d");
    assert_eq!(app.shown_names(), ["b", "d", "f"]);
    assert!(app.selected_names().is_empty());
    app.press("cmd-backspace");
    app.wait(Duration::from_secs(1));
    assert!(!app.has("perform"));
}

#[gpui_kit::test]
fn a_row_that_the_search_hides_during_an_interruption_leaves_the_selection(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.engine.staging.interrupt();
    app.cx.run_until_parked();
    app.click_with(1, Modifiers::none());
    app.press("cmd-f");
    app.input("f");
    app.press("escape");
    assert_eq!(app.shown_names(), ["b", "d", "f"]);
    assert!(app.selected_names().is_empty());
}

#[gpui_kit::test]
fn the_selection_returns_after_a_new_reading_during_an_interruption(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(1, Modifiers::none());
    app.engine.staging.interrupt();
    app.cx.run_until_parked();
    app.press("cmd-r");
    assert!(app.shown_names().is_empty());
    app.engine.staging.restore();
    app.cx.run_until_parked();
    assert_eq!(app.selected_names(), ["d"]);
    // Another object with the same name does not return into the selection.
    app.engine.staging.interrupt();
    app.cx.run_until_parked();
    app.press("cmd-r");
    app.engine.staging.remove("ConfigMap", "shop", "d");
    app.engine.staging.restore();
    app.cx.run_until_parked();
    app.add_config_map("d");
    assert_eq!(app.shown_names(), ["b", "d", "f"]);
    assert!(app.selected_names().is_empty());
}

#[gpui_kit::test]
fn an_object_that_disappears_during_the_first_reading_leaves_the_selection(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    let list = app.list();
    let reading = Update {
        state: WatchState::Loading,
        ..removal(&[])
    };
    list.update(app.cx, |list, cx| list.apply(reading, cx));
    app.click_with(1, Modifiers::none());
    app.engine.staging.remove("ConfigMap", "shop", "d");
    list.update(app.cx, |list, cx| list.apply(removal(&["d"]), cx));
    app.cx.run_until_parked();
    app.add_config_map("d");
    assert_eq!(app.shown_names(), ["b", "d", "f"]);
    assert!(app.selected_names().is_empty());
}

#[gpui_kit::test]
fn the_arrow_keys_move_in_a_menu_after_a_removal(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_with(1, Modifiers::none());
    app.remove_config_map("d");
    app.open_menu(0);
    for key in ["down", "up"] {
        app.press(key);
        assert!(app.selected_names().is_empty(), "{key} moves the selection");
        assert_eq!(app.marked_row(), Some(0));
    }
    // The key moves from the first command to the last one, which deletes.
    app.press("enter");
    app.wait(Duration::from_secs(1));
    app.click("cancel-change");
    app.wait(Duration::from_secs(1));
    assert_eq!(app.calls(), Vec::<String>::new());
    // The position of the removed object is still valid.
    app.press("down");
    assert_eq!(app.selected_names(), ["f"]);
}

#[gpui_kit::test]
fn a_link_replaces_the_position_of_a_removed_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    for name in ["h", "j"] {
        app.add_config_map(name);
    }
    app.click_with(3, Modifiers::none());
    app.remove_config_map("h");
    let object = app.object("ConfigMap", "b");
    app.show(Destination::Object(object, DetailTab::Overview));
    assert_eq!(app.selected_names(), ["b"]);
    app.press("down");
    assert_eq!(app.selected_names(), ["d"]);
}

#[gpui_kit::test]
fn all_keys_continue_at_the_position_of_a_removed_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    for name in ["h", "j"] {
        app.add_config_map(name);
    }
    for key in [
        "down",
        "up",
        "shift-down",
        "shift-up",
        "pagedown",
        "pageup",
        "shift-pagedown",
        "shift-pageup",
    ] {
        app.click_with(2, Modifiers::none());
        assert_eq!(app.selected_names(), ["f"]);
        app.remove_config_map("f");
        app.press(key);
        assert_eq!(app.selected_names(), ["h"], "{key}");
        app.add_config_map("f");
    }
    // The next keys extend the selection from the new row.
    app.press("shift-down");
    assert_eq!(app.selected_names(), ["h", "j"]);
}

#[gpui_kit::test]
fn an_update_without_a_selection_reads_no_keys(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    let list = app.list();
    let reads = |update: Update<Row>, app: &mut TestApp<'_>| {
        app.cx.update(|cx| {
            let before = list.read(cx).key_reads(cx);
            list.update(cx, |list, cx| {
                list.apply(update, cx);
                // The drawing of the rows also reads keys, so the list changes without a drawing.
                list.take_updates(cx);
            });
            list.read(cx).key_reads(cx) - before
        })
    };
    // The table uses the keys only after the first selection.
    app.click_with(1, Modifiers::none());
    assert!(reads(removal(&[]), &mut app) > 0);
    app.remove_config_map("d");
    assert!(app.selected_names().is_empty());
    assert_eq!(reads(removal(&["b"]), &mut app), 0);
    assert_eq!(app.shown_names(), ["f"]);
}

#[gpui_kit::test]
fn a_click_on_an_object_that_disappears_selects_no_new_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    app.click_before_drawing(&["d"], 1, MouseButton::Left);
    assert_eq!(app.shown_details().as_deref(), Some("d"));
    assert!(app.selected_names().is_empty());
    app.add_config_map("d");
    assert_eq!(app.shown_names(), ["b", "d", "f"]);
    assert!(app.selected_names().is_empty());
}

#[gpui_kit::test]
fn an_update_keeps_the_texts_of_the_other_rows(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open_config_maps();
    let list = app.list();
    let ids = |app: &TestApp<'_>| list.read_with(app.cx, |list, _| list.shown_ids());
    let is_same = |first: &str, second: &str| std::ptr::eq(first.as_ptr(), second.as_ptr());
    // A short text has no shared memory, so the names need more than 23 bytes.
    let (first, last) = (
        "a-config-map-with-a-long-name",
        "g-config-map-with-a-long-name",
    );
    app.add_config_map(first);
    app.add_config_map(last);
    let before = ids(&app);
    app.remove_config_map("b");
    app.add_config_map("e");
    let after = ids(&app);
    assert_eq!(app.shown_names(), [first, "d", "e", "f", last]);
    assert!(is_same(&after[0], &before[0]));
    assert!(is_same(&after[4], &before[4]));
}
