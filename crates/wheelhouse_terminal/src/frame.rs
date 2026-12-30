//! What the view draws, in cells instead of pixels.

use std::ops::Range;

use alacritty_terminal::{
    index::{Column, Point},
    term::{
        TermMode,
        cell::{Cell, Flags, Hyperlink},
        color::Colors,
        point_to_viewport, viewport_to_point,
    },
    vte::ansi::{Color, CursorShape, NamedColor},
};
use gpui_kit::Hsla;
use unicode_width::UnicodeWidthChar as _;

use crate::{
    Style,
    blocks::Block,
    screen::{Cells, Screen},
};

/// The strength of dim text compared with other text.
const DIM_OPACITY: f32 = 0.6;
/// The number of combining characters that the view draws in one cell. A program
/// can send any number.
const MAX_COMBINING: usize = 8;

/// Everything that the view draws.
pub struct Frame {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    /// Rows with text of the input method, which cover other text.
    pub composition: Vec<(usize, Row)>,
}

/// One row of the screen.
#[derive(Debug, Default, PartialEq)]
pub struct Row {
    pub backgrounds: Vec<Span<Hsla>>,
    pub selection: Option<Range<usize>>,
    pub blocks: Vec<(usize, Block, Hsla)>,
    pub texts: Vec<Text>,
    pub lines: Vec<Span<(LineKind, Hsla)>>,
}

/// Neighboring cells that share a value.
#[derive(Clone, Debug, PartialEq)]
pub struct Span<T> {
    pub columns: Range<usize>,
    pub value: T,
}

/// Characters that the view draws at once.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub column: usize,
    pub content: String,
    pub format: Format,
    /// The number of characters. `None` means that `content` is one cell with
    /// characters that the font combines.
    pub count: Option<usize>,
}

/// The properties that the characters of a [`Text`] share.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub color: Hsla,
    pub is_bold: bool,
    pub is_italic: bool,
    /// The columns of each character: 1 or 2.
    pub width: usize,
}

/// A line below or through the text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineKind {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
    Strikethrough,
}

/// The cursor, which has the shape that the program selected.
#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub width: usize,
    pub shape: CursorShape,
    /// The character below a cursor that fills the cell.
    pub text: Option<Text>,
}

/// The state of the view that changes the picture.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub style: &'a Style,
    pub is_focused: bool,
    /// The link below the pointer.
    pub link: Option<&'a Hyperlink>,
    /// The text that the input method has not finished.
    pub composition: Option<&'a Composition>,
}

/// Text that the input method has not finished.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Composition {
    pub text: String,
    /// The part that the input method converts, in UTF-16 code units.
    pub selection: Range<usize>,
}

impl Frame {
    pub fn new(screen: &Screen, view: View<'_>) -> Self {
        let colors = screen.term().colors();
        let selection = screen.selection();
        let rows = (0..screen.cells().rows)
            .map(|row| {
                let line = viewport_to_point(screen.offset(), Point::new(row, Column(0))).line;
                let mut content = Row::new(&screen.grid()[line][..], colors, view);
                content.selection = selection
                    .filter(|range| (range.start.line..=range.end.line).contains(&line))
                    .map(|range| {
                        let (first, last) = screen.columns_in(range, line);
                        first.0..last.0 + 1
                    });
                content
            })
            .collect();
        let composition = view.composition.map(|text| text.rows(screen, view.style));
        Self {
            rows,
            cursor: Cursor::new(screen, view).filter(|_| composition.is_none()),
            composition: composition.unwrap_or_default(),
        }
    }
}

/// A character of a [`Composition`] on the screen.
struct Placed {
    character: char,
    /// The position in the text, in UTF-16 code units.
    index: usize,
    row: usize,
    column: usize,
    width: usize,
}

impl Composition {
    /// Returns the row and the column of a position in UTF-16 code units.
    pub fn position(&self, index: usize, screen: &Screen) -> Option<(usize, usize)> {
        let placed = self.place(screen);
        let character = placed.iter().rfind(|placed| placed.index <= index)?;
        Some((character.row, character.column))
    }

    /// Continues long text in the next row. If no row is left, the text starts
    /// in a higher row.
    fn place(&self, screen: &Screen) -> Vec<Placed> {
        let Some((mut row, mut column)) = cursor_position(screen) else {
            return Vec::new();
        };
        let Cells { columns, rows } = screen.cells();
        let mut index = 0;
        let mut placed: Vec<Placed> = Vec::new();
        for character in self.text.chars() {
            let width = character.width().unwrap_or_default();
            if column + width > columns {
                row += 1;
                column = 0;
            }
            placed.push(Placed {
                character,
                index,
                row,
                column,
                width,
            });
            column += width;
            index += character.len_utf16();
        }
        let overflow = (row + 1).saturating_sub(rows);
        placed.retain(|placed| placed.row >= overflow);
        for placed in &mut placed {
            placed.row -= overflow;
        }
        placed
    }

    fn rows(&self, screen: &Screen, style: &Style) -> Vec<(usize, Row)> {
        let mut rows: Vec<(usize, Row)> = Vec::new();
        for placed in self.place(screen) {
            if rows.last().is_none_or(|(row, _)| *row != placed.row) {
                rows.push((placed.row, Row::default()));
            }
            let Some((_, row)) = rows.last_mut() else {
                continue;
            };
            if placed.width == 0 {
                // A combining character belongs to the character before it.
                if let Some(text) = row.texts.last_mut() {
                    text.content.push(placed.character);
                }
                continue;
            }
            let mut cell = Cell {
                c: placed.character,
                ..Cell::default()
            };
            cell.flags.set(Flags::WIDE_CHAR, placed.width == 2);
            row.push_text(placed.column, &cell, style.foreground);
            // The part that the input method converts has a stronger line.
            let kind = if self.selection.contains(&placed.index) {
                LineKind::Double
            } else {
                LineKind::Single
            };
            for column in placed.column..placed.column + placed.width {
                extend(&mut row.backgrounds, column, style.background);
                extend(&mut row.lines, column, (kind, style.foreground));
            }
        }
        rows
    }
}

/// Returns the row and the column of the cursor, unless it is below the visible
/// lines.
pub fn cursor_position(screen: &Screen) -> Option<(usize, usize)> {
    let mut point = screen.grid().cursor.point;
    let cell = &screen.grid()[point];
    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
        // A program can delete the first half of a wide character.
        point.column.0 = point.column.saturating_sub(1);
    }
    let point = point_to_viewport(screen.offset(), point)?;
    (point.line < screen.cells().rows).then_some((point.line, point.column.0))
}

impl Cursor {
    fn new(screen: &Screen, view: View<'_>) -> Option<Self> {
        if !screen.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let shape = match screen.term().cursor_style().shape {
            CursorShape::Hidden => return None,
            _ if !view.is_focused => CursorShape::HollowBlock,
            shape => shape,
        };
        let (row, column) = cursor_position(screen)?;
        let line = viewport_to_point(screen.offset(), Point::new(row, Column(column)));
        let cell = &screen.grid()[line];
        let mut below = Row::default();
        if shape == CursorShape::Block && !cell.flags.contains(Flags::HIDDEN) {
            below.push_text(column, cell, view.style.background);
        }
        Some(Self {
            row,
            column,
            width: cell_width(cell),
            shape,
            text: below.texts.pop(),
        })
    }
}

fn cell_width(cell: &Cell) -> usize {
    if cell.flags.contains(Flags::WIDE_CHAR) {
        2
    } else {
        1
    }
}

impl Row {
    fn new(cells: &[Cell], colors: &Colors, view: View<'_>) -> Self {
        let mut row = Self::default();
        for (column, cell) in cells.iter().enumerate() {
            let (mut foreground, mut background) = (cell.fg, cell.bg);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut foreground, &mut background);
            }
            if background != Color::Named(NamedColor::Background) {
                let color = view.style.color(background, colors);
                extend(&mut row.backgrounds, column, color);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            if cell.flags.contains(Flags::BOLD) {
                foreground = brighten(foreground);
            }
            let mut color = view.style.color(foreground, colors);
            if cell.flags.contains(Flags::DIM) {
                color = color.opacity(DIM_OPACITY);
            }
            row.push_text(column, cell, color);
            row.push_lines(column, cell, color, colors, view);
        }
        row
    }

    /// Adds the character of a cell, to the previous text if both look alike.
    fn push_text(&mut self, column: usize, cell: &Cell, color: Hsla) {
        // The cell of a tab stop contains the control character.
        if cell.c == ' ' && cell.zerowidth().is_none() || cell.c.is_control() {
            return;
        }
        if let Some(block) = Block::new(cell.c) {
            self.blocks.push((column, block, color));
            return;
        }
        // Two characters with the letters of a country are one flag.
        if is_regional_indicator(cell.c)
            && let Some(text) = self.texts.last_mut()
            && text.column + 1 == column
            && text.count.is_none()
            && text.content.chars().all(is_regional_indicator)
        {
            text.content.push(cell.c);
            return;
        }
        let format = Format {
            color,
            is_bold: cell.flags.contains(Flags::BOLD),
            is_italic: cell.flags.contains(Flags::ITALIC),
            width: cell_width(cell),
        };
        let combining = cell.zerowidth().unwrap_or_default();
        if !combining.is_empty() || needs_shaping(cell.c) || is_regional_indicator(cell.c) {
            let combining = combining.iter().take(MAX_COMBINING);
            self.texts.push(Text {
                column,
                content: std::iter::once(&cell.c).chain(combining).collect(),
                format,
                count: None,
            });
            return;
        }
        if let Some(text) = self.texts.last_mut()
            && text.format == format
            && let Some(count) = &mut text.count
            // A program can write a character over half of a wide character.
            && let Some(gap) = column.checked_sub(text.column + *count * format.width)
        {
            // Spaces have no wide form, so they only fit between narrow characters.
            if gap == 0 || format.width == 1 {
                text.content.extend(std::iter::repeat_n(' ', gap));
                text.content.push(cell.c);
                *count += gap + 1;
                return;
            }
        }
        self.texts.push(Text {
            column,
            content: cell.c.into(),
            format,
            count: Some(1),
        });
    }

    fn push_lines(
        &mut self,
        column: usize,
        cell: &Cell,
        color: Hsla,
        colors: &Colors,
        view: View<'_>,
    ) {
        const KINDS: [(Flags, LineKind); 5] = [
            (Flags::UNDERLINE, LineKind::Single),
            (Flags::DOUBLE_UNDERLINE, LineKind::Double),
            (Flags::UNDERCURL, LineKind::Curly),
            (Flags::DOTTED_UNDERLINE, LineKind::Dotted),
            (Flags::DASHED_UNDERLINE, LineKind::Dashed),
        ];
        let kind = KINDS
            .into_iter()
            .find_map(|(flag, kind)| cell.flags.contains(flag).then_some(kind));
        let is_link = view.link.is_some() && cell.hyperlink().as_ref() == view.link;
        if let Some(kind) = kind.or(is_link.then_some(LineKind::Single)) {
            let color = cell
                .underline_color()
                .map_or(color, |color| view.style.color(color, colors));
            extend(&mut self.lines, column, (kind, color));
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            extend(&mut self.lines, column, (LineKind::Strikethrough, color));
        }
    }
}

/// Returns the color of bold text. Programs such as `htop` use bold black as
/// gray, because old terminals had no other way to select the bright colors.
fn brighten(color: Color) -> Color {
    match color {
        Color::Named(name) if (name as usize) < NamedColor::BrightBlack as usize => {
            Color::Named(name.to_bright())
        }
        _ => color,
    }
}

fn is_regional_indicator(character: char) -> bool {
    matches!(character, '\u{1f1e6}'..='\u{1f1ff}')
}

/// Returns whether the position of a character depends on its neighbors.
///
/// The view draws these characters one by one, because the text system could
/// change their order or combine them.
fn needs_shaping(character: char) -> bool {
    matches!(
        character,
        // Right-to-left scripts, the scripts of India and Southeast Asia, and
        // the presentation forms of Hebrew and Arabic.
        '\u{590}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' | '\u{fb1d}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}'
    )
}

/// Adds a cell to the last span with the same value, or adds a span.
fn extend<T: PartialEq>(spans: &mut Vec<Span<T>>, column: usize, value: T) {
    // A cell has at most two lines, so the span to extend is one of the last two.
    let last = spans
        .iter_mut()
        .rev()
        .take(2)
        .find(|span| span.columns.end == column && span.value == value);
    match last {
        Some(span) => span.columns.end = column + 1,
        None => spans.push(Span {
            columns: column..column + 1,
            value,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn frame(columns: usize, rows: usize, output: &str) -> Frame {
        let mut screen = Screen::new(Cells::new(columns, rows));
        screen.write(output.as_bytes());
        draw(&screen, None)
    }

    fn draw(screen: &Screen, composition: Option<&Composition>) -> Frame {
        let view = View {
            style: &testing::style(),
            is_focused: true,
            link: None,
            composition,
        };
        Frame::new(screen, view)
    }

    fn texts(row: &Row) -> Vec<(usize, &str, Option<usize>)> {
        row.texts
            .iter()
            .map(|text| (text.column, text.content.as_str(), text.count))
            .collect()
    }

    #[test]
    fn text_with_the_same_format_is_one_text() {
        let frame = frame(20, 1, "ab  cd \x1b[31me f\x1b[0m   ");
        let row = &frame.rows[0];
        assert_eq!(texts(row), [(0, "ab  cd", Some(6)), (7, "e f", Some(3))]);
        assert_eq!(row.texts[1].format.color, testing::style().ansi[1]);
    }

    #[test]
    fn wide_and_combined_characters_have_their_own_texts() {
        let frame = frame(20, 1, "a漢字b漢 字e\u{301}xשל");
        assert_eq!(
            texts(&frame.rows[0]),
            [
                (0, "a", Some(1)),
                (1, "漢字", Some(2)),
                (5, "b", Some(1)),
                (6, "漢", Some(1)),
                (9, "字", Some(1)),
                (11, "e\u{301}", None),
                (12, "x", Some(1)),
                (13, "ש", None),
                (14, "ל", None),
            ]
        );
    }

    #[test]
    fn a_flag_keeps_the_following_text_in_its_cells() {
        let frame = frame(20, 1, "a\u{1f1ef}\u{1f1f5}b\u{1f1ef}");
        assert_eq!(
            texts(&frame.rows[0]),
            [
                (0, "a", Some(1)),
                (1, "\u{1f1ef}\u{1f1f5}", None),
                (3, "b", Some(1)),
                (4, "\u{1f1ef}", None),
            ]
        );
    }

    #[test]
    fn blocks_are_no_text() {
        let style = testing::style();
        let frame = frame(20, 1, "a\x1b[32m█▄\x1b[0mb");
        let row = &frame.rows[0];
        assert_eq!(texts(row), [(0, "a  b", Some(4))]);
        let blocks: Vec<_> = row
            .blocks
            .iter()
            .map(|(column, _, color)| (*column, *color))
            .collect();
        assert_eq!(blocks, [(1, style.ansi[2]), (2, style.ansi[2])]);
    }

    #[test]
    fn bold_text_has_the_bright_color() {
        let style = testing::style();
        let frame = frame(20, 1, "\x1b[1;30ma\x1b[38;5;0mb\x1b[39mc");
        let colors: Vec<_> = frame.rows[0]
            .texts
            .iter()
            .map(|text| text.format.color)
            .collect();
        assert_eq!(colors, [style.ansi[8], style.ansi[0], style.foreground]);
    }

    #[test]
    fn a_program_cannot_send_endless_combining_characters() {
        let frame = frame(20, 1, &format!("e{}", "\u{301}".repeat(1_000)));
        let text = &frame.rows[0].texts[0];
        assert_eq!(text.content.chars().count(), 1 + MAX_COMBINING);
    }

    #[test]
    fn attributes_change_the_colors() {
        let style = testing::style();
        let frame = frame(20, 1, "\x1b[7mab\x1b[27;44mc\x1b[0;2md\x1b[0;8;41me");
        let row = &frame.rows[0];
        let span = |columns, value| Span { columns, value };
        assert_eq!(
            row.backgrounds,
            [
                span(0..2, style.foreground),
                span(2..3, style.ansi[4]),
                span(4..5, style.ansi[1]),
            ]
        );
        let colors: Vec<_> = row.texts.iter().map(|text| text.format.color).collect();
        assert_eq!(
            colors,
            [
                style.background,
                style.foreground,
                style.foreground.opacity(DIM_OPACITY)
            ]
        );
    }

    #[test]
    fn lines_continue_over_spaces() {
        let style = testing::style();
        let frame = frame(20, 1, "\x1b[4;9ma b\x1b[0m\x1b[4:3;58;5;1mc\x1b[0m");
        let line = |columns, kind, color| Span {
            columns,
            value: (kind, color),
        };
        assert_eq!(
            frame.rows[0].lines,
            [
                line(0..3, LineKind::Single, style.foreground),
                line(0..3, LineKind::Strikethrough, style.foreground),
                line(3..4, LineKind::Curly, style.ansi[1]),
            ]
        );
    }

    #[test]
    fn the_cursor_has_the_selected_shape() {
        let cursor = |output| frame(10, 2, output).cursor;
        let block = cursor("a漢\x1b[1;3H").unwrap();
        assert_eq!((block.column, block.width), (1, 2));
        assert_eq!(block.text.unwrap().content, "漢");
        let beam = cursor("a\x1b[6 q").unwrap();
        assert_eq!((beam.shape, beam.text), (CursorShape::Beam, None));
        assert_eq!(cursor("a\x1b[?25l"), None);
    }

    #[test]
    fn the_cursor_disappears_with_its_line() {
        let mut screen = Screen::new(Cells::new(10, 2));
        screen.write(b"1\r\n2\r\n3");
        screen.scroll(alacritty_terminal::grid::Scroll::Top);
        assert_eq!(draw(&screen, None).cursor, None);
    }

    #[test]
    fn unfinished_text_starts_at_the_cursor_and_wraps() {
        let mut screen = Screen::new(Cells::new(5, 2));
        screen.write("a\r\n$ ".as_bytes());
        let composition = Composition {
            text: "にほん".into(),
            selection: 1..2,
        };
        let frame = draw(&screen, Some(&composition));
        assert_eq!(frame.cursor, None);
        let rows: Vec<_> = frame
            .composition
            .iter()
            .map(|(row, content)| (*row, texts(content)))
            .collect();
        // The last row is full, so the text starts one row higher.
        assert_eq!(
            rows,
            [
                (0, vec![(2, "に", Some(1))]),
                (1, vec![(0, "ほん", Some(2))])
            ]
        );
        let kinds: Vec<_> = frame.composition[1]
            .1
            .lines
            .iter()
            .map(|line| line.value.0)
            .collect();
        assert_eq!(kinds, [LineKind::Double, LineKind::Single]);
        assert_eq!(composition.position(2, &screen), Some((1, 2)));
    }

    /// The interpreter keeps halves of wide characters if a program deletes the
    /// other half.
    #[test]
    fn random_output_never_fails() {
        const PARTS: [&str; 24] = [
            "漢",
            "字",
            "a",
            " ",
            "\t",
            "\u{301}",
            "\r",
            "\n",
            "\x08",
            "\x1b[H",
            "\x1b[P",
            "\x1b[2@",
            "\x1b[X",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[L",
            "\x1b[M",
            "\x1b[4h",
            "\x1b[4l",
            "\x1b[?7l",
            "\x1b[?7h",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[3J",
        ];
        let mut random = testing::Random::new(3);
        for _ in 0..300 {
            let mut screen = Screen::new(Cells::new(8, 3));
            for _ in 0..120 {
                match random.below(12) {
                    0 => {
                        let columns = 2 + random.below(9);
                        screen.resize(Cells::new(columns, 1 + random.below(5)));
                    }
                    1 => screen.scroll(alacritty_terminal::grid::Scroll::Delta(1)),
                    2 => screen.select_all(),
                    3 => screen.clear(),
                    _ => {
                        screen.write(PARTS[random.below(PARTS.len())].as_bytes());
                    }
                }
                draw(&screen, None);
                screen.selected_text();
                screen.text();
            }
        }
    }
}
