//! Tests of the dialog with the settings.

use gpui_kit::component::{WindowExt as _, input::AnyInputState};

use super::*;
use crate::settings::{CONTEXT_COLORS, LOG_LINES};

impl TestApp<'_> {
    fn has_dialog(&mut self) -> bool {
        self.cx
            .update_window(self.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }

    /// Returns whether an element with a name for VoiceOver is visible.
    fn has_name(&mut self, name: &str) -> bool {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find_by_label(name).is_some()
            })
            .unwrap()
    }

    /// Returns whether the element with a name is a selected choice.
    fn is_checked(&mut self, name: &str) -> bool {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.find_by_label(name).checked() == Some(true)
            })
            .unwrap()
    }

    /// Returns the height of a line in the editor with the keyboard focus.
    fn line_height(&mut self) -> f32 {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.refresh();
                window.render_frame(cx);
                let Some(AnyInputState::Editor(state)) = window.focused_input(cx) else {
                    panic!("no editor has the keyboard focus");
                };
                let caret = state.read(cx).prepaint_caret_geometry().unwrap();
                caret.line_height().as_f32()
            })
            .unwrap()
    }

    fn values(&self) -> Values {
        self.cx.read(|cx| Settings::get(cx).clone())
    }
}

#[gpui_kit::test]
fn the_keyboard_searches_and_closes_the_settings(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.press("cmd-,");
    // The search has the keyboard at the start.
    app.input("option key");
    assert!(app.has_name("Symbols"));
    assert!(!app.has_name("Smaller text"));
    // The Return key in the search keeps the results.
    app.press("enter");
    app.wait(Duration::from_secs(1));
    assert!(app.has_dialog());
    // The first press clears the search.
    app.press("escape");
    assert!(app.has_dialog());
    assert!(app.has_name("Smaller text"));
    app.press("escape");
    app.wait(Duration::from_secs(1));
    assert!(!app.has_dialog());
    app.press("cmd-,");
    assert!(app.has_dialog());
}

#[gpui_kit::test]
fn the_search_finds_a_context(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.press("cmd-,");
    app.input("staging");
    assert!(app.has_name("Protected: staging"));
    assert!(!app.has_name("Protected: production"));
}

#[gpui_kit::test]
fn the_choices_apply_at_once(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.press("cmd-,");
    app.click_name("5,000");
    app.click_name("5 min");
    app.click_name("Symbols");
    let values = app.values();
    assert_eq!(values.log_lines, 5_000);
    assert_eq!(values.metrics_interval, 300);
    assert!(values.option_types_symbols);
    app.click_name("Meta");
    assert!(!app.values().option_types_symbols);
}

#[gpui_kit::test]
fn a_saved_value_without_a_choice_can_change(cx: &mut TestAppContext) {
    let values = Values {
        log_lines: 7_000,
        ..Values::default()
    };
    let mut app = TestApp::with_values(InventedEngine::default(), values, cx);
    app.press("cmd-,");
    for lines in LOG_LINES {
        assert!(!app.is_checked(&crate::format::digits(lines as usize)));
    }
    app.click_name("50,000");
    assert_eq!(app.values().log_lines, 50_000);
    assert!(app.is_checked("50,000"));
}

#[gpui_kit::test]
fn the_colors_are_one_stop_of_the_tab_key(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let staging = app.context("staging").id();
    let first = app.values().color(&staging);
    app.press("cmd-,");
    app.click_name("Connections");
    app.focus_by_tab(("color", usize::from(first)));
    app.press("right");
    let second = (first + 1) % CONTEXT_COLORS;
    assert_eq!(app.values().color(&staging), second);
    assert!(app.is_checked(&format!("Color {} of staging", second + 1)));
    app.press("tab");
    assert!(app.has_focus(("protected", 0_usize)));
    app.press("shift-tab");
    assert!(app.has_focus(("color", usize::from(second))));
    app.click(("color", usize::from(first)));
    assert_eq!(app.values().color(&staging), first);
}

#[gpui_kit::test]
fn a_held_key_on_a_protection_opens_one_question(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let production = app.context("production");
    app.press("cmd-,");
    app.click_name("Connections");
    for key in ["space", "enter"] {
        app.focus_by_tab(("protected", 1_usize));
        app.press_long(key);
        assert!(app.values().is_protected(&production), "{key}");
        assert!(app.has("keep-protection"), "{key}");
        app.press("escape");
        app.wait(Duration::from_secs(1));
        assert!(!app.has("keep-protection"), "{key}");
        assert!(app.has_name("Protected: production"), "{key}");
        assert!(app.has_focus(("protected", 1_usize)), "{key}");
    }
}

#[gpui_kit::test]
fn the_keys_work_after_the_removal_of_a_file(cx: &mut TestAppContext) {
    let values = Values {
        files: vec!["/invented/one".into(), "/invented/two".into()],
        ..Values::default()
    };
    let mut app = TestApp::with_values(InventedEngine::default(), values, cx);
    app.press("cmd-,");
    app.click_name("Connections");
    app.focus_by_tab(("remove-added-file", 1_usize));
    app.press_long("enter");
    assert_eq!(
        app.values().files,
        ["/invented/one"].map(std::path::PathBuf::from)
    );
    app.press("escape");
    app.wait(Duration::from_secs(1));
    assert!(!app.has_dialog());
}

#[gpui_kit::test]
fn the_text_size_applies_to_the_yaml(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.edit_yaml();
    let usual = app.line_height();
    app.act(|_, cx| Settings::update(cx, |values| values.text_size = 22));
    let large = app.line_height();
    assert!(large > usual * 1.3, "{usual} {large}");
}
