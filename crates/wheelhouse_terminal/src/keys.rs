//! The bytes that a program expects for keys, pasted text, and the mouse.
//!
//! The sequences are the ones of xterm, which `TERM=xterm-256color` describes.

use alacritty_terminal::{index::Point, term::TermMode};
use gpui_kit::{Keystroke, Modifiers};

const ESCAPE: u8 = 0x1b;
/// The character of ⌃C, which interrupts the program.
const INTERRUPT: u8 = 0x03;
const DELETE: u8 = 0x7f;
/// The largest position that the mouse report without SGR can express.
const LARGEST_LEGACY_POSITION: usize = 222;

/// The effect of ⌥ on a key that types text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OptionKey {
    /// The program receives the key after an escape character.
    #[default]
    Meta,
    /// The keyboard layout selects a symbol.
    Symbols,
}

/// Returns the bytes for a key, or `None` if the key types text.
///
/// The input method handles text, because it can combine keys.
pub fn encode(keystroke: &Keystroke, mode: TermMode, option: OptionKey) -> Option<Vec<u8>> {
    let modifiers = keystroke.modifiers;
    // ⌘ and the Globe key belong to the app and to the system.
    if modifiers.platform || modifiers.function {
        return None;
    }
    let key = keystroke.key.as_str();
    let types_text = key == "space" || key.chars().count() == 1;
    let types_symbol = option == OptionKey::Symbols && modifiers.alt && !modifiers.control;
    if types_text && types_symbol {
        return None;
    }
    special(key, modifiers, mode).or_else(|| character(key, modifiers))
}

fn special(key: &str, modifiers: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let Modifiers {
        control,
        alt,
        shift,
        ..
    } = modifiers;
    let only_alt = alt && !control && !shift;
    let bytes = match key {
        "enter" => with_meta(alt, b"\r"),
        "tab" if shift => b"\x1b[Z".to_vec(),
        "tab" => with_meta(alt, b"\t"),
        "escape" => with_meta(alt, &[ESCAPE]),
        "backspace" => with_meta(alt, if control { b"\x08" } else { &[DELETE] }),
        "space" if control => with_meta(alt, b"\0"),
        "space" if alt => with_meta(alt, b" "),
        // Shells move by words with these keys, without any configuration.
        "left" if only_alt => b"\x1bb".to_vec(),
        "right" if only_alt => b"\x1bf".to_vec(),
        "up" => cursor_key('A', modifiers, mode),
        "down" => cursor_key('B', modifiers, mode),
        "right" => cursor_key('C', modifiers, mode),
        "left" => cursor_key('D', modifiers, mode),
        "home" => cursor_key('H', modifiers, mode),
        "end" => cursor_key('F', modifiers, mode),
        "insert" => numbered_key(2, modifiers),
        "delete" => numbered_key(3, modifiers),
        "pageup" => numbered_key(5, modifiers),
        "pagedown" => numbered_key(6, modifiers),
        _ => return function_key(key, modifiers),
    };
    Some(bytes)
}

fn function_key(key: &str, modifiers: Modifiers) -> Option<Vec<u8>> {
    /// The numbers of F5 to F20. The gaps are the ones of the VT220.
    const NUMBERS: [u8; 16] = [
        15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
    ];
    let number: usize = key.strip_prefix('f')?.parse().ok()?;
    match number {
        1..=4 => {
            let letter = char::from(b"PQRS"[number - 1]);
            let sequence = match modifier_code(modifiers) {
                1 => format!("\x1bO{letter}"),
                code => format!("\x1b[1;{code}{letter}"),
            };
            Some(sequence.into_bytes())
        }
        5..=20 => Some(numbered_key(NUMBERS[number - 5], modifiers)),
        _ => None,
    }
}

fn character(key: &str, modifiers: Modifiers) -> Option<Vec<u8>> {
    // Keys of other scripts type text, also with ⌥.
    let &[byte] = key.as_bytes() else {
        return None;
    };
    let byte = if modifiers.shift {
        byte.to_ascii_uppercase()
    } else {
        byte
    };
    if modifiers.control {
        return Some(with_meta(modifiers.alt, &[control_character(byte)?]));
    }
    modifiers.alt.then(|| with_meta(true, &[byte]))
}

/// Returns the character for ⌃ and a key. The digits are the ones of the VT220,
/// because some keyboards have no key for the control characters above 26.
fn control_character(byte: u8) -> Option<u8> {
    match byte {
        b'@'..=b'_' | b'a'..=b'z' => Some(byte & 0x1f),
        b'2' => Some(0),
        b'3'..=b'7' => Some(byte - b'3' + ESCAPE),
        b'8' | b'?' => Some(DELETE),
        b'/' | b'-' => Some(0x1f),
        _ => None,
    }
}

fn with_meta(is_meta: bool, bytes: &[u8]) -> Vec<u8> {
    let prefix: &[u8] = if is_meta { &[ESCAPE] } else { &[] };
    [prefix, bytes].concat()
}

/// Returns the number that describes modifiers in a sequence. 1 means none.
fn modifier_code(modifiers: Modifiers) -> u8 {
    1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.control)
}

fn cursor_key(letter: char, modifiers: Modifiers, mode: TermMode) -> Vec<u8> {
    match modifier_code(modifiers) {
        1 if mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{letter}"),
        1 => format!("\x1b[{letter}"),
        code => format!("\x1b[1;{code}{letter}"),
    }
    .into_bytes()
}

fn numbered_key(number: u8, modifiers: Modifiers) -> Vec<u8> {
    match modifier_code(modifiers) {
        1 => format!("\x1b[{number}~"),
        code => format!("\x1b[{number};{code}~"),
    }
    .into_bytes()
}

/// Returns the bytes for lines that the wheel scrolls in a program without
/// mouse reports, such as `less`.
pub fn scroll(lines: i32, mode: TermMode) -> Vec<u8> {
    let letter = if lines > 0 { 'A' } else { 'B' };
    cursor_key(letter, Modifiers::default(), mode).repeat(lines.unsigned_abs() as usize)
}

/// Returns the bytes for text from the clipboard.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // Without these characters, the text cannot end the paste early and run
        // a command.
        let text = text.replace([ESCAPE, INTERRUPT].map(char::from), "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// Returns the bytes for a change of the keyboard focus.
pub fn focus(is_focused: bool) -> Vec<u8> {
    if is_focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec()
}

/// What the mouse does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseAction {
    Press(Button),
    Release(Button),
    /// The pointer moves, with the pressed button.
    Move(Option<Button>),
    ScrollUp,
    ScrollDown,
}

/// A button that a program can receive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Returns the bytes for the mouse, or `None` if the program does not want them.
/// `cell` is a position on the screen, from the top left.
pub fn mouse(
    action: MouseAction,
    cell: Point<usize>,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    const NO_BUTTON: u8 = 3;
    const MOTION: u8 = 32;
    const WHEEL: u8 = 64;
    let wanted = match action {
        MouseAction::Move(Some(_)) => TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION,
        MouseAction::Move(None) => TermMode::MOUSE_MOTION,
        _ => TermMode::MOUSE_MODE,
    };
    if !mode.intersects(wanted) {
        return None;
    }
    let is_sgr = mode.contains(TermMode::SGR_MOUSE);
    let button = match action {
        // Only SGR tells which button the user released.
        MouseAction::Release(_) if !is_sgr => NO_BUTTON,
        MouseAction::Press(button) | MouseAction::Release(button) => button as u8,
        MouseAction::Move(button) => MOTION + button.map_or(NO_BUTTON, |button| button as u8),
        MouseAction::ScrollUp => WHEEL,
        MouseAction::ScrollDown => WHEEL + 1,
    };
    let code = button
        + 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let (column, row) = (cell.column.0, cell.line);
    if is_sgr {
        let end = if matches!(action, MouseAction::Release(_)) {
            'm'
        } else {
            'M'
        };
        let report = format!("\x1b[<{code};{};{}{end}", column + 1, row + 1);
        return Some(report.into_bytes());
    }
    if column > LARGEST_LEGACY_POSITION || row > LARGEST_LEGACY_POSITION {
        return None;
    }
    let position = |value: usize| value as u8 + b' ' + 1;
    Some(vec![
        ESCAPE,
        b'[',
        b'M',
        b' ' + code,
        position(column),
        position(row),
    ])
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::Column;

    use super::*;

    fn bytes(key: &'static str, mode: TermMode) -> Option<String> {
        bytes_with(key, mode, OptionKey::Meta)
    }

    fn bytes_with(key: &'static str, mode: TermMode, option: OptionKey) -> Option<String> {
        let bytes = encode(&Keystroke::parse(key).unwrap(), mode, option)?;
        Some(String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn keys_send_the_sequences_of_xterm() {
        let sequences = [
            ("enter", "\r"),
            ("shift-enter", "\r"),
            ("alt-enter", "\x1b\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("backspace", "\x7f"),
            ("alt-backspace", "\x1b\x7f"),
            ("ctrl-backspace", "\x08"),
            ("up", "\x1b[A"),
            ("down", "\x1b[B"),
            ("right", "\x1b[C"),
            ("left", "\x1b[D"),
            ("shift-up", "\x1b[1;2A"),
            ("ctrl-right", "\x1b[1;5C"),
            ("ctrl-alt-shift-left", "\x1b[1;8D"),
            ("alt-left", "\x1bb"),
            ("alt-right", "\x1bf"),
            ("home", "\x1b[H"),
            ("end", "\x1b[F"),
            ("insert", "\x1b[2~"),
            ("delete", "\x1b[3~"),
            ("pageup", "\x1b[5~"),
            ("ctrl-pagedown", "\x1b[6;5~"),
            ("f1", "\x1bOP"),
            ("shift-f4", "\x1b[1;2S"),
            ("f5", "\x1b[15~"),
            ("f12", "\x1b[24~"),
            ("ctrl-f20", "\x1b[34;5~"),
        ];
        for (key, sequence) in sequences {
            assert_eq!(
                bytes(key, TermMode::NONE).as_deref(),
                Some(sequence),
                "{key}"
            );
        }
    }

    #[test]
    fn an_application_can_select_other_cursor_keys() {
        let mode = TermMode::APP_CURSOR;
        assert_eq!(bytes("up", mode).as_deref(), Some("\x1bOA"));
        assert_eq!(bytes("end", mode).as_deref(), Some("\x1bOF"));
        assert_eq!(bytes("ctrl-up", mode).as_deref(), Some("\x1b[1;5A"));
        assert_eq!(scroll(2, mode), b"\x1bOA\x1bOA");
        assert_eq!(scroll(-1, TermMode::NONE), b"\x1b[B");
    }

    #[test]
    fn control_and_option_change_characters() {
        let sequences = [
            ("ctrl-a", "\x01"),
            ("ctrl-c", "\x03"),
            ("ctrl-shift-c", "\x03"),
            ("ctrl-z", "\x1a"),
            ("ctrl-[", "\x1b"),
            ("ctrl-\\", "\x1c"),
            ("ctrl-space", "\0"),
            ("ctrl-2", "\0"),
            ("ctrl-6", "\x1e"),
            ("ctrl-/", "\x1f"),
            ("alt-b", "\x1bb"),
            ("alt-shift-b", "\x1bB"),
            ("alt-.", "\x1b."),
            ("alt-space", "\x1b "),
            ("ctrl-alt-c", "\x1b\x03"),
        ];
        for (key, sequence) in sequences {
            assert_eq!(
                bytes(key, TermMode::NONE).as_deref(),
                Some(sequence),
                "{key}"
            );
        }
    }

    #[test]
    fn option_can_type_symbols() {
        let sequence = |key| bytes_with(key, TermMode::NONE, OptionKey::Symbols);
        for key in ["alt-b", "alt-shift-b", "alt-.", "alt-5", "alt-space"] {
            assert_eq!(sequence(key), None, "{key}");
        }
        // These keys type no symbol, so ⌥ keeps its effect.
        for key in [
            "alt-left",
            "alt-right",
            "alt-up",
            "alt-enter",
            "alt-backspace",
            "ctrl-alt-c",
            "ctrl-alt-space",
        ] {
            let expected = bytes(key, TermMode::NONE);
            assert!(expected.is_some(), "{key}");
            assert_eq!(sequence(key), expected, "{key}");
        }
    }

    #[test]
    fn text_and_commands_of_the_app_send_no_sequence() {
        for key in [
            "a", "shift-a", "space", "é", "alt-¥", "cmd-c", "cmd-left", "ctrl-,",
        ] {
            assert_eq!(bytes(key, TermMode::NONE), None, "{key}");
        }
    }

    #[test]
    fn pasted_text_cannot_end_the_paste() {
        assert_eq!(paste("a\r\nb\nc", TermMode::NONE), b"a\rb\rc");
        assert_eq!(
            paste("a\n\x1b[201~\x03rm", TermMode::BRACKETED_PASTE),
            b"\x1b[200~a\r[201~rm\x1b[201~"
        );
    }

    #[test]
    fn a_program_receives_the_mouse_events_that_it_requested() {
        let cell = Point::new(2, Column(299));
        let report = |action, modifiers, mode| {
            mouse(action, cell, modifiers, mode).map(|bytes| String::from_utf8(bytes).unwrap())
        };
        let press = MouseAction::Press(Button::Left);
        let plain = Modifiers::default();
        let clicks = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(report(press, plain, TermMode::SGR_MOUSE), None);
        assert_eq!(report(press, plain, clicks).unwrap(), "\x1b[<0;300;3M");
        assert_eq!(
            report(press, Modifiers::control(), clicks).unwrap(),
            "\x1b[<16;300;3M"
        );
        assert_eq!(
            report(MouseAction::Release(Button::Right), plain, clicks).unwrap(),
            "\x1b[<2;300;3m"
        );
        assert_eq!(
            report(MouseAction::ScrollDown, plain, clicks).unwrap(),
            "\x1b[<65;300;3M"
        );

        let drag = MouseAction::Move(Some(Button::Middle));
        let motion = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        assert_eq!(report(drag, plain, clicks), None);
        assert_eq!(report(drag, plain, motion).unwrap(), "\x1b[<33;300;3M");
        assert_eq!(report(MouseAction::Move(None), plain, motion), None);
    }

    #[test]
    fn the_old_mouse_report_has_a_largest_position() {
        let mode = TermMode::MOUSE_REPORT_CLICK;
        let report = |column, action| {
            mouse(
                action,
                Point::new(0, Column(column)),
                Modifiers::default(),
                mode,
            )
        };
        let press = MouseAction::Press(Button::Left);
        assert_eq!(report(0, press).unwrap(), b"\x1b[M !!");
        assert_eq!(report(222, press).unwrap(), b"\x1b[M \xff!");
        assert_eq!(report(223, press), None);
        let release = MouseAction::Release(Button::Left);
        assert_eq!(report(0, release).unwrap(), b"\x1b[M#!!");
    }
}
