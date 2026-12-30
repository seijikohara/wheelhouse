//! The lines of a log for the screen.

use std::{collections::VecDeque, ops::Range, sync::Arc};

use serde_json::Value;
use wheelhouse_core::{LogLine, LogSource};

/// A color that a program selected for its output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// One of the 16 colors that the theme defines.
    Named(u8),
    Rgb(u32),
}

/// The appearance that a program selected for a part of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub color: Option<Color>,
    pub is_bold: bool,
    pub is_dim: bool,
}

/// How important a line is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Normal,
    Warning,
    Error,
}

/// A line without control characters.
#[derive(Clone, Debug)]
pub struct Line {
    /// The position of the container in [`LogBuffer::sources`].
    pub source: usize,
    pub time: Option<jiff::Timestamp>,
    pub text: Arc<str>,
    pub looks: Vec<(Range<usize>, Look)>,
    pub level: Level,
}

impl Line {
    /// Returns the memory for the content.
    fn bytes(&self) -> usize {
        self.text.len() + size_of_val(self.looks.as_slice())
    }

    /// Returns the text with one line for each value, if the line is a JSON object.
    pub fn expanded(&self) -> Option<String> {
        if !self.text.trim_start().starts_with('{') {
            return None;
        }
        let value: Value = serde_json::from_str(&self.text).ok()?;
        serde_json::to_string_pretty(&value).ok()
    }
}

/// The latest lines of a log. Each line keeps its number, even after the buffer
/// removed older lines.
#[derive(Debug, Default)]
pub struct LogBuffer {
    lines: VecDeque<Line>,
    /// The number of the first line.
    first: u64,
    /// The memory for the content of all lines.
    bytes: usize,
    sources: Vec<Arc<LogSource>>,
}

impl LogBuffer {
    /// Adds lines. Returns their numbers.
    pub fn extend(&mut self, lines: Vec<LogLine>) -> Range<u64> {
        let start = self.end();
        for line in lines {
            let known = self.sources.iter().position(|known| *known == line.source);
            let source = known.unwrap_or_else(|| {
                self.sources.push(line.source.clone());
                self.sources.len() - 1
            });
            let (text, looks) = interpret(&line.text);
            let line = Line {
                source,
                time: line.time,
                level: level(&text),
                text: text.into(),
                looks,
            };
            self.bytes += line.bytes();
            self.lines.push_back(line);
        }
        start..self.end()
    }

    /// Removes the oldest lines above a number of lines or bytes. The newest line stays
    /// in any case. Returns the number of the first line.
    pub fn trim(&mut self, lines: usize, bytes: usize) -> u64 {
        while self.lines.len() > lines.max(1) || (self.bytes > bytes && self.lines.len() > 1) {
            let Some(line) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= line.bytes();
            self.first += 1;
        }
        self.first
    }

    /// Returns whether the buffer removed lines.
    pub fn is_shortened(&self) -> bool {
        self.first > 0
    }

    pub fn line(&self, number: u64) -> Option<&Line> {
        let index = number.checked_sub(self.first)?;
        self.lines.get(usize::try_from(index).ok()?)
    }

    pub fn numbers(&self) -> Range<u64> {
        self.first..self.end()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn sources(&self) -> &[Arc<LogSource>] {
        &self.sources
    }

    fn end(&self) -> u64 {
        self.first + self.lines.len() as u64
    }
}

/// Returns the places of a text in a line. The case of the ASCII letters does not
/// matter.
pub fn matches(text: &str, needle: &str) -> Vec<Range<usize>> {
    let (bytes, needle) = (text.as_bytes(), needle.as_bytes());
    let mut found = Vec::new();
    if needle.is_empty() {
        return found;
    }
    let mut start = 0;
    while let Some(part) = bytes.get(start..start + needle.len()) {
        if part.eq_ignore_ascii_case(needle) {
            found.push(start..start + needle.len());
            start += needle.len();
        } else {
            start += 1;
        }
    }
    found
}

/// Returns the importance that the program gave to a line.
fn level(text: &str) -> Level {
    // The level is at the start of a line, and the words can also be in a message.
    const START: usize = 160;
    let mut end = text.len().min(START);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let start = &text[..end];
    let named = |names: &[&str]| {
        let mut words = start.split(|letter: char| !letter.is_ascii_alphabetic());
        // JSON has small letters, so only the value of its level counts there.
        let is_level = start
            .split_once("\"level\"")
            .or_else(|| start.split_once("\"severity\""))
            .and_then(|(_, rest)| rest.split('"').nth(1))
            .is_some_and(|value| names.iter().any(|name| name.eq_ignore_ascii_case(value)));
        is_level || words.any(|word| names.contains(&word))
    };
    if named(&["ERROR", "FATAL", "CRITICAL", "PANIC"]) {
        Level::Error
    } else if named(&["WARN", "WARNING"]) {
        Level::Warning
    } else {
        Level::Normal
    }
}

/// Removes the control sequences of a terminal, and returns the colors separately.
fn interpret(raw: &str) -> (String, Vec<(Range<usize>, Look)>) {
    // A progress bar replaces its line with a carriage return.
    let raw = raw.trim_end_matches('\r');
    let raw = raw.rsplit('\r').next().unwrap_or(raw);
    let mut text = String::with_capacity(raw.len());
    let mut looks = Vec::new();
    let mut look = Look::default();
    let mut start = 0;
    let mut letters = raw.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\u{1b}' => match letters.next() {
                Some('[') => {
                    let mut parameters = String::new();
                    let end = letters.by_ref().find(|letter| {
                        let is_end = ('@'..='~').contains(letter);
                        if !is_end {
                            parameters.push(*letter);
                        }
                        is_end
                    });
                    if end == Some('m') {
                        if look != Look::default() && start < text.len() {
                            looks.push((start..text.len(), look));
                        }
                        start = text.len();
                        change(&mut look, &parameters);
                    }
                }
                // A title or a link ends with a bell or with a string terminator.
                Some(']') => {
                    while let Some(letter) = letters.next() {
                        if letter == '\u{7}'
                            || (letter == '\u{1b}' && letters.next_if_eq(&'\\').is_some())
                        {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => text.push_str("    "),
            letter if letter.is_control() => {}
            letter => text.push(letter),
        }
    }
    if look != Look::default() && start < text.len() {
        looks.push((start..text.len(), look));
    }
    (text, looks)
}

/// Applies the parameters of a sequence for colors.
fn change(look: &mut Look, parameters: &str) {
    let mut numbers = parameters
        .split([';', ':'])
        .map(|number| number.parse::<u32>().unwrap_or(0));
    while let Some(number) = numbers.next() {
        match number {
            0 => *look = Look::default(),
            1 => look.is_bold = true,
            2 => look.is_dim = true,
            22 => (look.is_bold, look.is_dim) = (false, false),
            30..=37 => look.color = Some(Color::Named((number - 30) as u8)),
            90..=97 => look.color = Some(Color::Named((number - 90 + 8) as u8)),
            39 => look.color = None,
            38 | 48 => {
                let color = match numbers.next() {
                    Some(5) => numbers.next().map(indexed),
                    Some(2) => {
                        let mut part = || numbers.next().unwrap_or(0).min(255);
                        Some(Color::Rgb(part() << 16 | part() << 8 | part()))
                    }
                    _ => None,
                };
                // A color behind the text could make it unreadable.
                if number == 38 {
                    look.color = color;
                }
            }
            _ => {}
        }
    }
}

/// Returns a color of the palette with 256 colors.
fn indexed(number: u32) -> Color {
    /// The brightness of the six steps of the color cube.
    const STEPS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    match number {
        0..16 => Color::Named(number as u8),
        16..232 => {
            let cube = number - 16;
            let step = |divisor: u32| STEPS[(cube / divisor % 6) as usize];
            Color::Rgb(step(36) << 16 | step(6) << 8 | step(1))
        }
        _ => {
            let gray = 8 + (number.min(255) - 232) * 10;
            Color::Rgb(gray << 16 | gray << 8 | gray)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(pod: &str, text: &str) -> LogLine {
        LogLine {
            source: Arc::new(LogSource {
                pod: pod.to_owned(),
                container: "web".to_owned(),
            }),
            time: None,
            text: text.to_owned(),
        }
    }

    #[test]
    fn long_lines_have_a_limit_too() {
        let mut buffer = LogBuffer::default();
        let long = "x".repeat(100);
        buffer.extend((0..10).map(|_| line("a", &long)).collect());
        assert_eq!(buffer.trim(50, 1_000), 0);
        assert_eq!(buffer.trim(50, 999), 1);
        assert_eq!(buffer.trim(50, 250), 8);
        // The colors use memory too.
        let colors = "\u{1b}[31mred\u{1b}[0m".repeat(10);
        buffer.extend(vec![line("a", &colors)]);
        assert_eq!(buffer.trim(50, 250), 10);
        // The newest line stays in any case, so the log never looks empty.
        assert_eq!(buffer.trim(50, 1), 10);
        assert_eq!(buffer.numbers(), 10..11);
        buffer.extend(vec![line("a", "short")]);
        assert_eq!(buffer.trim(50, 5), 11);
        buffer.extend(vec![line("a", "x")]);
        assert_eq!(buffer.trim(50, 6), 11);
    }

    #[test]
    fn a_line_keeps_its_number() {
        let mut buffer = LogBuffer::default();
        let lines = |range: Range<usize>| range.map(|n| line("a", &n.to_string())).collect();
        assert_eq!(buffer.extend(lines(0..5)), 0..5);
        assert_eq!(buffer.trim(3, 1_000), 2);
        assert_eq!(buffer.extend(lines(5..6)), 5..6);
        assert!(buffer.line(1).is_none());
        assert_eq!(&*buffer.line(2).unwrap().text, "2");
        assert_eq!(&*buffer.line(5).unwrap().text, "5");
        assert_eq!(buffer.numbers(), 2..6);
        buffer.extend(vec![line("b", "x"), line("a", "y")]);
        assert_eq!(buffer.sources().len(), 2);
        assert_eq!(buffer.line(7).unwrap().source, 0);
    }

    #[test]
    fn colors_become_looks() {
        let (text, looks) = interpret("a \u{1b}[1;31mred\u{1b}[0m \u{1b}[38;5;46mgreen\u{1b}[K");
        assert_eq!(text, "a red green");
        let red = Look {
            color: Some(Color::Named(1)),
            is_bold: true,
            is_dim: false,
        };
        assert_eq!(looks[0], (2..5, red));
        assert_eq!(looks[1].0, 6..11);
        assert_eq!(looks[1].1.color, Some(Color::Rgb(0x00FF00)));
    }

    #[test]
    fn other_control_characters_disappear() {
        assert_eq!(interpret("10%\r50%\r100%\r").0, "100%");
        assert_eq!(interpret("\u{1b}]0;title\u{7}a\tb\u{8}").0, "a    b");
        assert_eq!(interpret("\u{1b}]8;;http://a\u{1b}\\link").0, "link");
        assert_eq!(interpret("end\u{1b}[").0, "end");
    }

    #[test]
    fn the_search_ignores_the_case() {
        assert_eq!(matches("Error: no error", "ERROR"), [0..5, 10..15]);
        assert_eq!(matches("aaa", "aa"), vec![0..2; 1]);
        assert_eq!(matches("日本語", "本"), vec![3..6; 1]);
        assert!(matches("abc", "").is_empty());
        assert!(matches("ab", "abc").is_empty());
    }

    #[test]
    fn the_level_of_a_line_is_known() {
        assert_eq!(level(r#"{"level":"error","msg":"x"}"#), Level::Error);
        assert_eq!(level(r#"{"level":"info","msg":"no error"}"#), Level::Normal);
        assert_eq!(level("2026-01-01 WARN slow"), Level::Warning);
        assert_eq!(level("the error counter is 0"), Level::Normal);
    }

    #[test]
    fn only_json_expands() {
        let mut buffer = LogBuffer::default();
        buffer.extend(vec![line("a", r#"{"b":1,"a":{"c":2}}"#), line("a", "{x}")]);
        let expanded = buffer.line(0).unwrap().expanded().unwrap();
        assert_eq!(expanded.lines().count(), 6);
        assert_eq!(buffer.line(1).unwrap().expanded(), None);
    }
}
