//! Tests of the output, the answers to the program, and the size.

use std::time::Duration;

use gpui_kit::{ClipboardItem, TestAppContext, px, size};

use super::{Harness, LONG};
use crate::TerminalEvent;

#[gpui_kit::test]
fn the_program_receives_the_last_size_one_time(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    for columns in 21..30 {
        view.resize(columns, 6);
        view.wait(Duration::from_millis(20));
        assert_eq!(view.events(), []);
    }
    view.wait(LONG);
    let resized = TerminalEvent::Resized {
        columns: 29,
        rows: 6,
    };
    assert_eq!(view.events(), [resized]);

    // The program does not receive a size that the user left again.
    view.resize(40, 6);
    view.resize(29, 6);
    view.wait(LONG);
    assert_eq!(view.events(), []);
}

#[gpui_kit::test]
fn a_view_without_space_keeps_its_size(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.write("text");
    view.cx.simulate_resize(size(px(5.), px(5.)));
    view.wait(LONG);
    assert_eq!(view.events(), []);
    assert_eq!(view.text(), "text");
}

#[gpui_kit::test]
fn long_output_leaves_time_for_the_window(cx: &mut TestAppContext) {
    const LINES: usize = 100_000;
    let mut view = Harness::new(cx, 80, 24);
    let mut output = String::new();
    for line in 0..LINES {
        output += &format!("line {line}\r\n");
    }
    output += "end";
    view.terminal
        .update(view.cx, |view, cx| view.write(output.as_bytes(), cx));
    // The first call interprets one part of the output.
    assert!(!view.text().ends_with("end"));
    assert!(view.text().contains("line 15000\n"));

    // The view interprets the other parts in the order of the output.
    for _ in 0..100 {
        view.wait(Duration::from_millis(4));
    }
    assert!(view.text().ends_with(&format!("line {}\nend", LINES - 1)));
    assert_eq!(view.history(), 10_000);
    assert_eq!(view.events(), []);
}

#[gpui_kit::test]
fn a_program_cannot_use_the_clipboard(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.cx
        .write_to_clipboard(ClipboardItem::new_string("secret".into()));
    view.write("\x1b]52;c;ZXZpbA==\x07\x1b]52;c;?\x07");
    let text = view.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(text.as_deref(), Some("secret"));
    assert_eq!(view.events(), []);
}

#[gpui_kit::test]
fn a_program_receives_answers(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    // The program asks for the position of the cursor and for the background.
    view.write("ab\x1b[6n\x1b]11;?\x07");
    assert_eq!(view.sent(), "\x1b[1;3R\x1b]11;rgb:0000/0000/0000\x07");
}

#[gpui_kit::test]
fn the_owner_receives_the_last_title_and_one_bell(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.write("\x1b]2;one\x07\x07\x07\x1b]2;two\x07\x07");
    let title = TerminalEvent::Title("two".into());
    assert_eq!(view.events(), [title, TerminalEvent::Bell]);
}

#[gpui_kit::test]
fn an_unfinished_update_appears_after_a_short_time(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 5);
    view.write("old\x1b[?2026h\r\nnew");
    assert_eq!(view.text(), "old");
    view.wait(LONG);
    assert_eq!(view.text(), "old\nnew");

    view.write("\x1b[?2026h\r\nnext\x1b[?2026l");
    assert_eq!(view.text(), "old\nnew\nnext");
}
