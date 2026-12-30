//! Tests of the selection, the links, the mouse reports, and the wheel.

use std::time::Duration;

use gpui_kit::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, point, px};

use super::{Harness, LONG};
use crate::TerminalEvent;

const NONE: Modifiers = Modifiers {
    control: false,
    alt: false,
    shift: false,
    platform: false,
    function: false,
};
const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..NONE
};
const ALT: Modifiers = Modifiers { alt: true, ..NONE };
const COMMAND: Modifiers = Modifiers {
    platform: true,
    ..NONE
};

/// Turns the wheel above the second cell of the second row.
fn turn(view: &mut Harness<'_>, lines: f32, modifiers: Modifiers) {
    let position = view.at(1, 1);
    view.cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(0., lines)),
        modifiers,
        ..ScrollEvent::default()
    });
}

#[gpui_kit::test]
fn a_drag_selects_characters(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("one two\r\n日本語 x");
    let (from, to) = (view.at(0, 4), view.at(1, 4));
    view.drag(from, to, NONE);
    assert_eq!(view.selected().as_deref(), Some("two\n日本"));

    // The other direction selects the same text.
    view.drag(to, from, NONE);
    assert_eq!(view.selected().as_deref(), Some("two\n日本"));

    // A click without a movement selects nothing.
    view.click(from, 1, NONE);
    assert_eq!(view.selected(), None);
    assert_eq!(view.sent(), "");
}

#[gpui_kit::test]
fn clicks_select_words_and_lines(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 4);
    view.write("ls /srv/a.txt x\r\nnext");
    let position = view.at(0, 5);
    view.click(position, 2, NONE);
    assert_eq!(view.selected().as_deref(), Some("/srv/a.txt"));
    view.click(position, 3, NONE);
    assert_eq!(
        view.selected().as_deref().map(str::trim_end),
        Some("ls /srv/a.txt x")
    );
}

#[gpui_kit::test]
fn shift_extends_and_option_selects_a_block(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 4);
    view.write("abcdef\r\nghijkl\r\nmnopqr");
    let (from, to) = (view.at(0, 1), view.at(0, 3));
    view.drag(from, to, NONE);
    assert_eq!(view.selected().as_deref(), Some("bc"));
    let further = view.at(1, 2);
    view.click(further, 1, SHIFT);
    assert_eq!(view.selected().as_deref(), Some("bcdef\ngh"));

    let to = view.at(2, 3);
    view.drag(from, to, ALT);
    assert_eq!(view.selected().as_deref(), Some("bc\nhi\nno"));
}

#[gpui_kit::test]
fn output_does_not_move_the_selection(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("one\r\ntwo\r\nend");
    let (from, to) = (view.at(1, 0), view.at(1, 3));
    view.drag(from, to, NONE);
    view.write(&"\r\nmore".repeat(20));
    assert_eq!(view.selected().as_deref(), Some("two"));

    // Text that the user types ends the selection.
    view.cx.simulate_input("a");
    assert_eq!(view.selected(), None);
}

#[gpui_kit::test]
fn output_does_not_move_the_lines_that_the_user_reads(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    for line in 0..20 {
        view.write(&format!("line {line}\r\n"));
    }
    turn(&mut view, 4., NONE);
    let visible = |view: &Harness<'_>| {
        view.terminal
            .read_with(view.cx, |view, _| view.screen.visible_text())
    };
    let before = visible(&view);
    view.write(&"more\r\n".repeat(7));
    assert_eq!(visible(&view), before);
    assert_eq!(view.offset(), 11);
}

#[gpui_kit::test]
fn a_drag_beyond_the_edge_scrolls(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    for line in 0..20 {
        view.write(&format!("line {line}\r\n"));
    }
    let from = view.at(1, 7);
    let above = point(from.x, px(-20.));
    view.cx.simulate_mouse_down(from, MouseButton::Left, NONE);
    view.cx.simulate_mouse_move(above, MouseButton::Left, NONE);
    for _ in 0..40 {
        view.wait(Duration::from_millis(40));
    }
    assert_eq!(view.offset(), view.history());
    view.cx.simulate_mouse_up(above, MouseButton::Left, NONE);
    let selected = view.selected().unwrap();
    assert!(selected.starts_with("\nline 1\n"), "{selected:?}");
    assert!(selected.ends_with("\nline 19"), "{selected:?}");

    // The release stops the movement.
    view.cx.simulate_keystrokes("shift-end");
    view.wait(LONG);
    assert_eq!(view.offset(), 0);
}

#[gpui_kit::test]
fn a_program_receives_the_mouse(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write("text\x1b[?1002h\x1b[?1006h");
    let (from, to) = (view.at(0, 1), view.at(2, 4));
    view.drag(from, to, NONE);
    assert_eq!(view.sent(), "\x1b[<0;2;1M\x1b[<32;5;3M\x1b[<0;5;3m");
    assert_eq!(view.selected(), None);

    // The program receives a movement in the same cell one time.
    view.cx.simulate_mouse_down(from, MouseButton::Right, ALT);
    view.cx.simulate_mouse_move(to, MouseButton::Right, ALT);
    view.cx.simulate_mouse_move(to, MouseButton::Right, ALT);
    view.cx.simulate_mouse_up(to, MouseButton::Right, ALT);
    assert_eq!(view.sent(), "\x1b[<10;2;1M\x1b[<42;5;3M\x1b[<10;5;3m");

    // The mode has no reports of movements without a button.
    view.cx.simulate_mouse_move(from, None, NONE);
    assert_eq!(view.sent(), "");
    view.write("\x1b[?1003h");
    view.cx.simulate_mouse_move(to, None, NONE);
    assert_eq!(view.sent(), "\x1b[<35;5;3M");

    // With Shift, the user selects text.
    let to = view.at(0, 4);
    view.drag(from, to, SHIFT);
    assert_eq!(view.selected().as_deref(), Some("ext"));
    assert_eq!(view.sent(), "");
}

#[gpui_kit::test]
fn the_wheel_scrolls_the_history_or_the_program(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 3);
    view.write(&"line\r\n".repeat(20));
    turn(&mut view, 3., NONE);
    assert_eq!((view.offset(), view.sent().as_str()), (3, ""));
    // A trackpad sends parts of a line.
    for _ in 0..4 {
        turn(&mut view, -0.5, NONE);
    }
    assert_eq!(view.offset(), 1);
    turn(&mut view, -5., NONE);
    assert_eq!(view.offset(), 0);

    view.write("\x1b[?1049h");
    turn(&mut view, 2., NONE);
    assert_eq!(view.sent(), "\x1b[A\x1b[A");
    view.write("\x1b[?1000h\x1b[?1006h");
    turn(&mut view, -2., NONE);
    assert_eq!(view.sent(), "\x1b[<65;2;2M\x1b[<65;2;2M");
}

#[gpui_kit::test]
fn the_scrollbar_does_not_select_text(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 10, 5);
    view.write(&"line\r\n".repeat(16));
    // The scrollbar appears after a movement of the lines.
    turn(&mut view, 1., NONE);
    let right = view.terminal.read_with(view.cx, |view, _| {
        view.geometry.unwrap().bounds.top_right() - point(px(7.), px(0.))
    });
    let bottom = right + point(px(0.), view.at(4, 0).y);
    view.drag(bottom, right, NONE);
    view.wait(LONG);
    assert_eq!(view.offset(), view.history());
    assert_eq!(view.selected(), None);
}

#[gpui_kit::test]
fn a_link_opens_with_command(cx: &mut TestAppContext) {
    let mut view = Harness::new(cx, 20, 3);
    let link = |address: &str| format!("\x1b]8;;{address}\x1b\\link\x1b]8;;\x1b\\\r\n");
    let address = "https://example.com/a?b=1";
    view.write(&(link(address) + &link("file:///etc/passwd") + "text"));
    let (web, file) = (view.at(0, 1), view.at(1, 1));
    view.click(web, 1, NONE);
    view.click(file, 1, COMMAND);
    assert_eq!(view.events(), []);

    let has_link = |view: &Harness<'_>| {
        view.terminal
            .read_with(view.cx, |view, _| view.pointer.link().is_some())
    };
    view.cx.simulate_mouse_move(web, None, NONE);
    assert!(!has_link(&view));
    view.cx.simulate_modifiers_change(COMMAND);
    assert!(has_link(&view));
    view.cx.simulate_modifiers_change(NONE);
    assert!(!has_link(&view));
    view.cx.simulate_mouse_move(file, None, COMMAND);
    assert!(!has_link(&view));

    view.click(web, 1, COMMAND);
    assert_eq!(view.events(), [TerminalEvent::OpenLink(address.into())]);
}
