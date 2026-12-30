//! Draws a [`Frame`] in the window.

use std::ops::Range;

use alacritty_terminal::{index::Point as Cell, vte::ansi::CursorShape};
use gpui_kit::{
    App, BorderStyle, Bounds, Font, FontFeatures, Hsla, Pixels, Point, SharedString, Size,
    TextAlign, TextRun, UnderlineStyle, Window, fill, font, outline, point, px, size,
};

use crate::{
    Style,
    blocks::Block,
    frame::{Cursor, Frame, LineKind, Row, Text},
    screen::Cells,
};

/// The space between the edge of the view and the text.
const PADDING: Pixels = px(8.);
/// The thickness of a line in relation to the size of the text.
const LINE_THICKNESS: f32 = 1. / 13.;
/// The thickness of a cursor that does not fill the cell.
const CURSOR_THICKNESS: Pixels = px(2.);

/// The positions of the cells in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub bounds: Bounds<Pixels>,
    pub cell: Size<Pixels>,
    /// The distance from the top of a cell to the baseline.
    baseline: Pixels,
    ascent: Pixels,
    descent: Pixels,
}

impl Geometry {
    pub fn new(bounds: Bounds<Pixels>, style: &Style, window: &Window) -> Self {
        let text_system = window.text_system();
        let font = text_system.resolve_font(&normal_font(style));
        let ascent = text_system.ascent(font, style.font_size);
        let descent = text_system.descent(font, style.font_size).abs();
        // A missing font must not cause a division by zero.
        let width = text_system.layout_width(font, style.font_size, 'm');
        let cell = size(width.max(px(1.)), (ascent + descent).ceil().max(px(1.)));
        Self {
            bounds,
            cell,
            baseline: baseline(cell.height, ascent, descent),
            ascent,
            descent,
        }
    }

    /// Returns whether at least one cell fits in the view. A hidden view has no
    /// space.
    pub fn has_space(&self) -> bool {
        let space = self.space();
        space.width >= self.cell.width && space.height >= self.cell.height
    }

    /// Returns the number of cells that fit in the view.
    pub fn cells(&self) -> Cells {
        let space = self.space();
        Cells::new(
            (space.width / self.cell.width).max(0.) as usize,
            (space.height / self.cell.height).max(0.) as usize,
        )
    }

    /// Returns the top left corner of a cell.
    pub fn position(&self, row: usize, column: usize) -> Point<Pixels> {
        self.origin()
            + point(
                self.cell.width * column as f32,
                self.cell.height * row as f32,
            )
    }

    /// Returns the cell at a position, and whether the position is in the right
    /// half of the cell. A position outside of the cells selects the nearest one.
    pub fn cell_at(&self, position: Point<Pixels>, cells: Cells) -> (Cell<usize>, bool) {
        let position = position - self.origin();
        let x = position.x / self.cell.width;
        let y = position.y / self.cell.height;
        let column = (x.max(0.) as usize).min(cells.columns - 1);
        let row = (y.max(0.) as usize).min(cells.rows - 1);
        let is_right = x - column as f32 >= 0.5;
        (
            Cell::new(row, alacritty_terminal::index::Column(column)),
            is_right,
        )
    }

    fn space(&self) -> Size<Pixels> {
        self.bounds.size - size(PADDING * 2., PADDING * 2.)
    }

    fn origin(&self) -> Point<Pixels> {
        self.bounds.origin + point(PADDING, PADDING)
    }

    fn area(&self, row: usize, columns: &Range<usize>) -> Bounds<Pixels> {
        Bounds::from_corners(
            self.position(row, columns.start),
            self.position(row + 1, columns.end),
        )
    }
}

/// Returns the baseline of text in the middle of a row.
fn baseline(row_height: Pixels, ascent: Pixels, descent: Pixels) -> Pixels {
    (row_height - ascent - descent) / 2. + ascent
}

fn normal_font(style: &Style) -> Font {
    Font {
        // A ligature would move the characters after it out of their cells.
        features: FontFeatures::disable_ligatures(),
        ..font(style.font_family.clone())
    }
}

/// Draws the frame.
pub fn paint(frame: Frame, geometry: &Geometry, style: &Style, window: &mut Window, cx: &mut App) {
    let rows = frame.rows.into_iter().enumerate();
    for (index, row) in rows.chain(frame.composition) {
        paint_row(index, row, geometry, style, window, cx);
    }
    if let Some(cursor) = frame.cursor {
        paint_cursor(cursor, geometry, style, window, cx);
    }
}

fn paint_row(
    index: usize,
    row: Row,
    geometry: &Geometry,
    style: &Style,
    window: &mut Window,
    cx: &mut App,
) {
    for span in row.backgrounds {
        window.paint_quad(fill(geometry.area(index, &span.columns), span.value));
    }
    if let Some(columns) = row.selection {
        window.paint_quad(fill(geometry.area(index, &columns), style.selection));
    }
    for (column, block, color) in row.blocks {
        paint_block(
            geometry.area(index, &(column..column + 1)),
            block,
            color,
            window,
        );
    }
    for text in row.texts {
        paint_text(index, text, geometry, style, window, cx);
    }
    for span in row.lines {
        let (kind, color) = span.value;
        paint_line(
            geometry.area(index, &span.columns),
            kind,
            color,
            geometry,
            style,
            window,
        );
    }
}

fn paint_block(area: Bounds<Pixels>, block: Block, color: Hsla, window: &mut Window) {
    let corner = |x: u8, y: u8| {
        let part = |eighths: u8| f32::from(eighths) / 8.;
        area.origin + point(area.size.width * part(x), area.size.height * part(y))
    };
    for part in block.parts.into_iter().flatten() {
        let bounds =
            Bounds::from_corners(corner(part.left, part.top), corner(part.right, part.bottom));
        window.paint_quad(fill(bounds, color.opacity(block.opacity)));
    }
}

fn paint_text(
    row: usize,
    text: Text,
    geometry: &Geometry,
    style: &Style,
    window: &mut Window,
    cx: &mut App,
) {
    let mut font = normal_font(style);
    if text.format.is_bold {
        font = font.bold();
    }
    if text.format.is_italic {
        font = font.italic();
    }
    let run = TextRun {
        len: text.content.len(),
        font,
        color: text.format.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let width = geometry.cell.width * text.format.width as f32;
    let line = window.text_system().shape_line(
        SharedString::from(text.content),
        style.font_size,
        &[run],
        text.count.map(|_| width),
    );
    let mut origin = geometry.position(row, text.column);
    if text.format.width > 1 {
        // The font of a wide character is another font, so the character can be
        // narrower than two cells.
        let natural = line.width() / text.count.unwrap_or(1) as f32;
        origin.x += (width - natural).max(px(0.)) / 2.;
    }
    // Text of another font keeps the baseline of the row.
    origin.y += geometry.baseline - baseline(geometry.cell.height, line.ascent, line.descent);
    let result = line.paint(
        origin,
        geometry.cell.height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    // The text system reports an error if it cannot draw a glyph. The rest of
    // the text stays readable.
    if let Err(error) = result {
        log::warn!("Failed to draw text of the terminal: {error}");
    }
}

fn paint_line(
    area: Bounds<Pixels>,
    kind: LineKind,
    color: Hsla,
    geometry: &Geometry,
    style: &Style,
    window: &mut Window,
) {
    let thickness = (style.font_size * LINE_THICKNESS).max(px(1.));
    let baseline = area.top() + geometry.baseline;
    let below = baseline + geometry.descent * 0.4;
    let mut line = |x: Pixels, y: Pixels, width: Pixels| {
        window.paint_quad(fill(
            Bounds::new(point(x, y), size(width, thickness)),
            color,
        ));
    };
    let mut pattern = |step: Pixels, filled: Pixels| {
        let count = (area.size.width / step).round() as usize;
        for index in 0..count {
            line(area.left() + step * index as f32, below, filled);
        }
    };
    match kind {
        LineKind::Single => line(area.left(), below, area.size.width),
        LineKind::Double => {
            line(area.left(), below - thickness, area.size.width);
            line(area.left(), below + thickness, area.size.width);
        }
        LineKind::Curly => window.paint_underline(
            point(area.left(), below - thickness),
            area.size.width,
            &UnderlineStyle {
                thickness,
                color: Some(color),
                wavy: true,
            },
        ),
        LineKind::Dotted => pattern(geometry.cell.width / 3., thickness),
        LineKind::Dashed => pattern(geometry.cell.width, geometry.cell.width * 0.6),
        // The middle of the lowercase letters.
        LineKind::Strikethrough => {
            line(
                area.left(),
                baseline - geometry.ascent * 0.3,
                area.size.width,
            );
        }
    }
}

fn paint_cursor(
    cursor: Cursor,
    geometry: &Geometry,
    style: &Style,
    window: &mut Window,
    cx: &mut App,
) {
    let area = geometry.area(cursor.row, &(cursor.column..cursor.column + cursor.width));
    let area = match cursor.shape {
        CursorShape::HollowBlock => {
            window.paint_quad(outline(area, style.cursor, BorderStyle::Solid));
            return;
        }
        CursorShape::Beam => Bounds::new(area.origin, size(CURSOR_THICKNESS, area.size.height)),
        CursorShape::Underline => Bounds::new(
            point(area.left(), area.bottom() - CURSOR_THICKNESS),
            size(area.size.width, CURSOR_THICKNESS),
        ),
        CursorShape::Block | CursorShape::Hidden => area,
    };
    window.paint_quad(fill(area, style.cursor));
    if let Some(text) = cursor.text {
        paint_text(cursor.row, text, geometry, style, window, cx);
    }
}
