//! The text of the terminal, without a view.

use std::{cell::RefCell, rc::Rc};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::{Dimensions, Grid, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionRange, SelectionType},
    term::{
        Config, Osc52, TermMode,
        cell::{Cell, Flags},
        viewport_to_point,
    },
    vte::ansi::{ClearMode, Handler as _, Processor},
};

/// The number of lines above the screen that the user can read again.
const HISTORY: usize = 10_000;
/// The distance between two tab stops, in columns.
const TAB_WIDTH: usize = 8;

/// The size of the screen in cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cells {
    pub columns: usize,
    pub rows: usize,
}

impl Cells {
    /// The size before the first layout. Programs expect this size by default.
    pub const INITIAL: Self = Self {
        columns: 80,
        rows: 24,
    };
    /// Two columns are the space for one wide character.
    const MIN: Self = Self {
        columns: 2,
        rows: 1,
    };
    /// More cells do not fit on a display. The limit bounds the memory.
    const MAX: Self = Self {
        columns: 1_000,
        rows: 500,
    };

    pub fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns: columns.clamp(Self::MIN.columns, Self::MAX.columns),
            rows: rows.clamp(Self::MIN.rows, Self::MAX.rows),
        }
    }
}

impl Dimensions for Cells {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// Collects the events of the interpreter.
#[derive(Clone, Default)]
pub struct Events(Rc<RefCell<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

/// The screen, the lines above the screen, and the selection.
pub struct Screen {
    term: Term<Events>,
    processor: Processor,
    events: Events,
}

impl Screen {
    pub fn new(cells: Cells) -> Self {
        let config = Config {
            scrolling_history: HISTORY,
            // A program in a container must not change or read the clipboard.
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let events = Events::default();
        Self {
            term: Term::new(config, &cells, events.clone()),
            processor: Processor::new(),
            events,
        }
    }

    pub fn term(&self) -> &Term<Events> {
        &self.term
    }

    pub fn grid(&self) -> &Grid<Cell> {
        self.term.grid()
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn cells(&self) -> Cells {
        Cells {
            columns: self.term.columns(),
            rows: self.term.screen_lines(),
        }
    }

    /// Interprets the output of the program and returns the events.
    pub fn write(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.processor.advance(&mut self.term, bytes);
        self.limit_offset();
        self.events.0.take()
    }

    /// Returns whether the program started an update that it did not finish.
    pub fn is_updating(&self) -> bool {
        self.processor.sync_timeout().sync_timeout().is_some()
    }

    /// Shows an update that the program did not finish.
    pub fn finish_update(&mut self) -> Vec<Event> {
        self.processor.stop_sync(&mut self.term);
        self.limit_offset();
        self.events.0.take()
    }

    pub fn resize(&mut self, cells: Cells) {
        self.term.resize(cells);
        self.limit_offset();
    }

    /// Keeps the visible lines inside of the grid. The interpreter can shorten
    /// the history without a change of the offset.
    fn limit_offset(&mut self) {
        self.term.grid_mut().scroll_display(Scroll::Delta(0));
    }

    /// Returns the number of lines between the last line and the lowest visible
    /// line.
    pub fn offset(&self) -> usize {
        self.grid().display_offset()
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        self.term.scroll_display(scroll);
    }

    /// Removes everything except the line with the cursor, which moves to the top.
    ///
    /// A program that uses the alternate screen draws its own screen, so the
    /// function keeps that screen.
    pub fn clear(&mut self) {
        if self.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.term.selection = None;
        let cursor = self.grid().cursor.point.line;
        // A long command starts in an earlier row.
        let mut first = cursor;
        while first > 0 && is_wrapped(self.grid(), first - 1) {
            first -= 1;
        }
        let grid = self.term.grid_mut();
        for line in first.0..=cursor.0 {
            let row = grid[Line(line)].clone();
            grid[Line(line - first.0)] = row;
        }
        grid.cursor.point.line = cursor - first.0;
        let next: Line = grid.cursor.point.line + 1;
        if next <= grid.bottommost_line() {
            grid.reset_region(next..);
        }
        self.term.clear_screen(ClearMode::Saved);
    }

    pub fn select(&mut self, kind: SelectionType, point: Point, side: Side) {
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, point: Point, side: Side) {
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn select_all(&mut self) {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        self.term.selection = Some(selection);
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selection(&self) -> Option<SelectionRange> {
        self.term.selection.as_ref()?.to_range(&self.term)
    }

    /// Returns the first and the last column of a line in a selection. A wide
    /// character is in the selection with both columns or not at all.
    pub fn columns_in(&self, range: SelectionRange, line: Line) -> (Column, Column) {
        let row = &self.grid()[line];
        let mut first = Column(0);
        let mut last = self.term.last_column();
        if range.is_block || line == range.start.line {
            first = range.start.column;
            if row[first].flags.contains(Flags::WIDE_CHAR_SPACER) {
                first.0 = first.saturating_sub(1);
            }
        }
        if range.is_block || line == range.end.line {
            last = range.end.column;
            // A program can delete the second half of a wide character.
            if row[last].flags.contains(Flags::WIDE_CHAR) {
                last = (last + 1).min(self.term.last_column());
            }
        }
        (first, last)
    }

    pub fn selected_text(&self) -> Option<String> {
        let text = self.text_in(self.selection()?);
        (!text.is_empty()).then_some(text)
    }

    /// Returns all lines, without the empty lines at the end.
    pub fn text(&self) -> String {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        let mut text = self.text_in(SelectionRange::new(start, end, false));
        text.truncate(text.trim_end_matches('\n').len());
        text
    }

    /// Returns the lines that the user sees.
    pub fn visible_text(&self) -> String {
        let start = viewport_to_point(self.offset(), Point::new(0, Column(0)));
        let end = Point::new(
            start.line + self.term.bottommost_line().0,
            self.term.last_column(),
        );
        self.text_in(SelectionRange::new(start, end, false))
    }

    /// Joins the rows of a line that continues in the next row. The rows of a
    /// block stay separate.
    fn text_in(&self, range: SelectionRange) -> String {
        let grid = self.grid();
        let last_column = self.term.last_column();
        let mut text = String::new();
        for line in (range.start.line.0..=range.end.line.0).map(Line) {
            let (first, last) = self.columns_in(range, line);
            let start = text.len();
            push_cells(&mut text, &grid[line][..=last], first.0);
            let continues = !range.is_block && last == last_column && is_wrapped(grid, line);
            if !continues {
                let end = text[start..].trim_end_matches(' ').len();
                text.truncate(start + end);
                if line != range.end.line {
                    text.push('\n');
                }
            }
        }
        text
    }
}

fn is_wrapped(grid: &Grid<Cell>, line: Line) -> bool {
    grid[line][grid.last_column()]
        .flags
        .contains(Flags::WRAPLINE)
}

/// Adds the characters of a row from the column `first`.
fn push_cells(text: &mut String, cells: &[Cell], first: usize) {
    // The interpreter stores a tab in the first cell and leaves the rest empty.
    let mut tab_end = 0;
    for (index, cell) in cells.iter().enumerate().skip(first) {
        let is_spacer = cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
        if is_spacer || (index < tab_end && cell.c == ' ') {
            continue;
        }
        if cell.c == '\t' {
            tab_end = (index / TAB_WIDTH + 1) * TAB_WIDTH;
        }
        text.push(cell.c);
        text.extend(cell.zerowidth().into_iter().flatten());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Random;

    fn screen(columns: usize, rows: usize, output: &str) -> Screen {
        let mut screen = Screen::new(Cells::new(columns, rows));
        screen.write(output.as_bytes());
        screen
    }

    fn select(screen: &mut Screen, kind: SelectionType, from: (i32, usize), to: (i32, usize)) {
        let point = |(line, column)| Point::new(Line(line), Column(column));
        screen.select(kind, point(from), Side::Left);
        screen.extend_selection(point(to), Side::Right);
    }

    #[test]
    fn the_text_joins_wrapped_rows() {
        let screen = screen(5, 3, "one two\r\n\r\nthree  \r\n");
        assert_eq!(screen.offset(), 0);
        assert_eq!(screen.text(), "one two\n\nthree");
        assert_eq!(screen.visible_text(), "three\n");
    }

    #[test]
    fn the_text_keeps_wide_and_combined_characters() {
        // The third character does not fit in the first row.
        let screen = screen(5, 3, "漢字か\u{3099}a\r\ne\u{301}");
        assert_eq!(screen.text(), "漢字か\u{3099}a\ne\u{301}");
    }

    #[test]
    fn a_selection_has_complete_wide_characters() {
        let mut screen = screen(6, 2, "a漢字b");
        select(&mut screen, SelectionType::Simple, (0, 2), (0, 3));
        assert_eq!(screen.selected_text().unwrap(), "漢字");
    }

    #[test]
    fn a_selection_of_the_last_row_has_no_text_of_other_rows() {
        let mut screen = screen(5, 3, "漢字漢");
        select(&mut screen, SelectionType::Simple, (0, 0), (0, 4));
        assert_eq!(screen.selected_text().unwrap(), "漢字");
    }

    #[test]
    fn a_tab_stays_a_tab() {
        let mut screen = screen(20, 1, "a\tb  c");
        assert_eq!(screen.text(), "a\tb  c");
        select(&mut screen, SelectionType::Simple, (0, 1), (0, 8));
        assert_eq!(screen.selected_text().unwrap(), "\tb");
    }

    #[test]
    fn a_click_selects_a_word_or_a_line() {
        let mut screen = screen(8, 3, "cat /etc/hosts\r\nend");
        select(&mut screen, SelectionType::Semantic, (0, 6), (0, 6));
        assert_eq!(screen.selected_text().unwrap(), "/etc/hosts");
        select(&mut screen, SelectionType::Lines, (1, 0), (1, 0));
        assert_eq!(screen.selected_text().unwrap(), "cat /etc/hosts");
    }

    #[test]
    fn a_block_has_one_line_for_each_row() {
        let mut screen = screen(8, 3, "abcd\r\nef\r\nghij");
        select(&mut screen, SelectionType::Block, (0, 1), (2, 2));
        assert_eq!(screen.selected_text().unwrap(), "bc\nf\nhi");
    }

    #[test]
    fn new_output_does_not_move_the_selection() {
        let mut screen = screen(8, 3, "one\r\ntwo\r\nthree");
        select(&mut screen, SelectionType::Simple, (1, 0), (1, 2));
        screen.write(&b"\r\nmore".repeat(100));
        assert_eq!(screen.selected_text().unwrap(), "two");

        screen.scroll(Scroll::Top);
        let offset = screen.offset();
        let text = screen.visible_text();
        screen.write(b"\r\nlast");
        assert_eq!(screen.offset(), offset + 1);
        assert_eq!(screen.visible_text(), text);
    }

    #[test]
    fn everything_includes_the_lines_above_the_screen() {
        let mut screen = screen(8, 2, "1\r\n2\r\n3\r\n4");
        screen.select_all();
        assert_eq!(screen.selected_text().unwrap(), "1\n2\n3\n4");
    }

    #[test]
    fn the_history_has_a_limit() {
        let output: String = (0..HISTORY + 100)
            .map(|line| format!("{line}\r\n"))
            .collect();
        let screen = screen(8, 5, &output);
        assert_eq!(screen.text().lines().count(), HISTORY + 4);
        assert!(screen.text().starts_with("96\n"));
    }

    #[test]
    fn clearing_keeps_the_command_with_the_cursor() {
        let mut terminal = screen(8, 5, &("old\r\n".repeat(20) + "$ long command"));
        terminal.clear();
        assert_eq!(terminal.text(), "$ long command");
        assert_eq!(terminal.grid().cursor.point, Point::new(Line(1), Column(6)));
        terminal.write(b"!\r\nnew");
        assert_eq!(terminal.text(), "$ long command!\nnew");

        let mut editor = screen(8, 2, "\x1b[?1049hfile");
        editor.clear();
        assert_eq!(editor.text(), "file");
    }

    #[test]
    fn a_program_cannot_use_the_clipboard() {
        let mut screen = screen(8, 2, "");
        let events = screen.write(b"\x1b]52;c;c2VjcmV0\x07\x1b]52;c;?\x07");
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn an_update_appears_at_once() {
        let mut screen = screen(8, 2, "old\x1b[?2026h\rnew");
        assert!(screen.is_updating());
        assert_eq!(screen.text(), "old");
        screen.write(b"\x1b[?2026l");
        assert!(!screen.is_updating());
        assert_eq!(screen.text(), "new");

        screen.write(b"\x1b[?2026h\rend");
        screen.finish_update();
        assert_eq!(screen.text(), "end");
    }

    #[test]
    fn the_output_can_arrive_in_any_parts() {
        let output = "\x1b[1;38;2;10;200;30mgr\u{fc}n\x1b[0m \x1b[4:3m漢字\x1b[24m\t\u{1f389}\r\n\
            \x1b]0;title 名\x1b\\\x1b]8;;https://example.com\x07link\x1b]8;;\x07\x1b[2;3Hx\x1b[K\
            e\u{301}\x1b[?2026h\x1b[41mbox\x1b[?2026l\x1b(0lqk\x1b(B\x1b[38:5:208mend"
            .repeat(3);
        let mut whole = Screen::new(Cells::new(20, 6));
        whole.write(output.as_bytes());
        let mut random = Random::new(7);
        for _ in 0..200 {
            let mut parts = Screen::new(Cells::new(20, 6));
            let mut rest = output.as_bytes();
            while !rest.is_empty() {
                let (part, next) = rest.split_at(1 + random.below(rest.len().min(12)));
                parts.write(part);
                rest = next;
            }
            assert_eq!(parts.text(), whole.text());
            // Each link has its own number, so the cells of the links differ.
            let format = |screen: &Screen| {
                let cells = screen.grid().display_iter();
                cells
                    .map(|cell| (cell.c, cell.fg, cell.bg, cell.flags))
                    .collect::<Vec<_>>()
            };
            assert_eq!(format(&parts), format(&whole));
        }
    }
}
