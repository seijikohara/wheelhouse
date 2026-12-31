//! Tests of the keyboard, the input method, and the clipboard.

use gpui_kit::{ClipboardItem, Focusable as _, Modifiers, TestAppContext, test::TestInput};

use super::{Harness, LONG};
use crate::{Clear, OptionKey, TextInput};

fn clipboard(view: &Harness<'_>) -> Option<String> {
    view.cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui_kit::test]
fn typed_text_reaches_the_program(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.cx.simulate_input("ls -A ~/");
    assert_eq!(view.sent(), "ls -A ~/");
}

#[gpui_kit::test]
fn keys_reach_the_program_and_not_the_views_around(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    for (keys, bytes) in [
        ("enter", "\r"),
        ("tab", "\t"),
        ("shift-tab", "\x1b[Z"),
        ("escape", "\x1b"),
        ("backspace", "\x7f"),
        ("space", " "),
        ("ctrl-c", "\x03"),
        ("ctrl-d", "\x04"),
        ("ctrl-a", "\x01"),
        ("ctrl-e", "\x05"),
        ("ctrl-k", "\x0b"),
        ("alt-b", "\x1bb"),
        ("up", "\x1b[A"),
        ("shift-left", "\x1b[1;2D"),
        ("home", "\x1b[H"),
        ("pageup", "\x1b[5~"),
        ("f1", "\x1bOP"),
        ("f12", "\x1b[24~"),
        // ⌘ belongs to the app.
        ("cmd-b", ""),
        ("cmd-k", ""),
    ] {
        view.cx.simulate_keystrokes(keys);
        assert_eq!(view.sent(), bytes, "{keys}");
    }
    let is_focused = view
        .cx
        .update(|window, cx| view.terminal.focus_handle(cx).is_focused(window));
    assert!(is_focused);

    view.write("\x1b[?1h");
    view.cx.simulate_keystrokes("up");
    assert_eq!(view.sent(), "\x1bOA");
}

#[gpui_kit::test]
fn option_types_the_symbol_of_the_keyboard_layout(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    // ⌥5 types a bracket with the German layout.
    view.cx.simulate_keystrokes("alt-5->[");
    assert_eq!(view.sent(), "\x1b5");
    let select = |view: &mut Harness<'_>, option| {
        view.terminal
            .update(view.cx, |view, _| view.set_option_key(option));
    };
    select(&mut view, OptionKey::Symbols);
    view.cx.simulate_keystrokes("alt-5->[");
    assert_eq!(view.sent(), "[");
    view.cx.simulate_keystrokes("alt-left");
    assert_eq!(view.sent(), "\x1bb");
    select(&mut view, OptionKey::Meta);
    view.cx.simulate_keystrokes("alt-5->[");
    assert_eq!(view.sent(), "\x1b5");
}

#[gpui_kit::test]
fn shift_scrolls_and_typed_text_shows_the_end(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.write(&"line\r\n".repeat(24));
    view.cx.simulate_keystrokes("shift-pageup");
    assert_eq!(view.offset(), 5);
    view.cx.simulate_keystrokes("shift-home");
    assert_eq!(view.offset(), 20);
    view.cx.simulate_keystrokes("shift-pagedown");
    assert_eq!(view.offset(), 15);
    assert_eq!(view.sent(), "");
    view.cx.simulate_input("a");
    assert_eq!((view.offset(), view.sent().as_str()), (0, "a"));

    // A program on the alternate screen receives the keys.
    view.write("\x1b[?1049h");
    view.cx.simulate_keystrokes("shift-pageup");
    assert_eq!(view.sent(), "\x1b[5;2~");
}

#[gpui_kit::test]
fn the_input_method_shows_its_text_at_the_cursor(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("ab");
    let input = || TextInput(view.terminal.clone());
    view.cx.update(|window, cx| {
        TestInput::new(input(), window).compose_text(None, "にほんご", Some(2..4), cx);
        let mut method = TestInput::new(input(), window);
        assert_eq!(method.marked_text_range(cx), Some(0..4));
        assert_eq!(method.selected_text_range(cx).unwrap().range, 2..4);
    });
    // The window with the candidates belongs to the converted part.
    let (position, expected) = view.terminal.read_with(view.cx, |view, _| {
        let geometry = view.geometry.unwrap();
        (view.input_bounds(2).unwrap(), geometry.position(0, 6))
    });
    assert_eq!(position.origin, expected);
    assert_eq!(view.sent(), "");

    view.cx.update(|window, cx| {
        TestInput::new(TextInput(view.terminal.clone()), window).commit_text("日本語", cx);
    });
    assert_eq!(view.sent(), "日本語");
    let composition = view
        .terminal
        .read_with(view.cx, |view, _| view.composition().cloned());
    assert_eq!(composition, None);
}

#[gpui_kit::test]
fn an_empty_text_and_a_lost_focus_end_the_composition(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    let compose = |view: &mut Harness<'_>, text: &str| {
        let input = TextInput(view.terminal.clone());
        view.cx.update(|window, cx| {
            TestInput::new(input, window).compose_text(None, text, None, cx);
        });
        view.terminal
            .read_with(view.cx, |view, _| view.composition().is_some())
    };
    assert!(compose(&mut view, "か"));
    assert!(!compose(&mut view, ""));
    assert!(compose(&mut view, "か"));
    view.cx.update(|window, cx| window.blur(cx));
    view.cx.run_until_parked();
    let is_composing = view
        .terminal
        .read_with(view.cx, |view, _| view.composition().is_some());
    assert!(!is_composing);
    assert_eq!(view.sent(), "");
}

#[gpui_kit::test]
fn copy_needs_a_selection(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.cx
        .write_to_clipboard(ClipboardItem::new_string("before".into()));
    view.write("one\r\ntwo");
    view.cx.simulate_keystrokes("cmd-c");
    assert_eq!(clipboard(&view).as_deref(), Some("before"));

    view.cx.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(clipboard(&view).unwrap().trim_end(), "one\ntwo");
    assert_eq!(view.sent(), "");
}

#[gpui_kit::test]
fn paste_follows_the_mode_of_the_program(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.cx
        .write_to_clipboard(ClipboardItem::new_string("a\nb\x1b[201~c".into()));
    view.write("\x1b[?2004h");
    view.cx.simulate_keystrokes("cmd-v");
    assert_eq!(view.sent(), "\x1b[200~a\rb[201~c\x1b[201~");

    view.write("\x1b[?2004l");
    view.cx
        .write_to_clipboard(ClipboardItem::new_string("a\r\nb".into()));
    view.cx.simulate_keystrokes("cmd-v");
    assert_eq!(view.sent(), "a\rb");
}

#[gpui_kit::test]
fn clear_keeps_the_line_with_the_cursor(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("1\r\n2\r\n3\r\n4\r\n$ ls");
    view.cx.dispatch_action(Clear);
    assert_eq!(view.text().trim_end(), "$ ls");
    assert_eq!((view.history(), view.sent().as_str()), (0, ""));
}

#[gpui_kit::test]
fn a_program_receives_changes_of_the_focus(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.cx.deactivate_window();
    view.cx.update(|window, _| window.activate_window());
    view.cx.run_until_parked();
    assert_eq!(view.sent(), "");

    view.write("\x1b[?1004h");
    view.cx.deactivate_window();
    assert_eq!(view.sent(), "\x1b[O");
    view.cx.update(|window, _| window.activate_window());
    view.cx.run_until_parked();
    assert_eq!(view.sent(), "\x1b[I");
    view.cx.update(|window, cx| window.blur(cx));
    view.cx.run_until_parked();
    assert_eq!(view.sent(), "\x1b[O");
}

#[gpui_kit::test]
fn an_ended_program_receives_nothing(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("\x1b[?1000h\x1b[?1006hbye");
    view.terminal
        .update(view.cx, |view, cx| view.end("Ended".into(), cx));
    view.cx.simulate_input("a");
    view.cx.simulate_keystrokes("enter ctrl-c");
    view.write("\x1b[c");
    view.resize(12, 6);
    view.wait(LONG);
    assert_eq!(view.events(), []);

    // The user can still copy the text.
    let (from, to) = (view.at(0, 0), view.at(0, 3));
    view.drag(from, to, Modifiers::default());
    assert_eq!(view.selected().as_deref(), Some("bye"));
    assert_eq!(view.events(), []);
}
