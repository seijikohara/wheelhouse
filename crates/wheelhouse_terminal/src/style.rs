//! The colors and the font of the terminal.

use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, NamedColor, Rgb},
};
use gpui_kit::{Hsla, Pixels, Rgba, SharedString};

/// The first index of the 6 × 6 × 6 color cube of the 256 colors.
const CUBE: usize = 16;
/// The first index of the 24 grays of the 256 colors.
const GRAYS: usize = 232;
/// The number of colors that an index can select.
const INDEXED_COLORS: usize = 256;
/// The levels of a channel in the color cube, as xterm defines them.
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The colors and the font of a terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    /// The color of text without its own color.
    pub foreground: Hsla,
    /// The color behind the text.
    pub background: Hsla,
    /// The color of the cursor. Text below the cursor has the color `background`.
    pub cursor: Hsla,
    /// The color behind selected text.
    pub selection: Hsla,
    /// Black, red, green, yellow, blue, magenta, cyan, and white, then the
    /// bright versions in the same order.
    pub ansi: [Hsla; 16],
    /// The name of a font in which all characters have the same width.
    pub font_family: SharedString,
    /// The size of the text.
    pub font_size: Pixels,
}

impl Style {
    /// Returns the color of a cell. `changed` holds the colors that the program
    /// defined.
    pub(crate) fn color(&self, color: Color, changed: &Colors) -> Hsla {
        match color {
            Color::Spec(rgb) => hsla(rgb),
            Color::Indexed(index) => self.indexed(index.into(), changed),
            Color::Named(name) => self.indexed(name as usize, changed),
        }
    }

    /// Returns the color with an index. An index above 255 is a `NamedColor`.
    pub(crate) fn indexed(&self, index: usize, changed: &Colors) -> Hsla {
        if let Some(rgb) = changed[index] {
            return hsla(rgb);
        }
        match index {
            0..CUBE => self.ansi[index],
            CUBE..GRAYS => {
                let index = index - CUBE;
                let level = |step: usize| CUBE_LEVELS[index / step % CUBE_LEVELS.len()];
                hsla(Rgb {
                    r: level(36),
                    g: level(6),
                    b: level(1),
                })
            }
            GRAYS..INDEXED_COLORS => {
                let level = 8 + 10 * (index - GRAYS) as u8;
                hsla(Rgb {
                    r: level,
                    g: level,
                    b: level,
                })
            }
            _ if index == NamedColor::Background as usize => self.background,
            _ if index == NamedColor::Cursor as usize => self.cursor,
            _ => self.foreground,
        }
    }
}

fn hsla(color: Rgb) -> Hsla {
    let channel = |value: u8| f32::from(value) / f32::from(u8::MAX);
    Rgba {
        r: channel(color.r),
        g: channel(color.g),
        b: channel(color.b),
        a: 1.,
    }
    .into()
}

/// Returns the color for an answer to the program.
pub(crate) fn rgb(color: Hsla) -> Rgb {
    let color = Rgba::from(color);
    let channel = |value: f32| (value * f32::from(u8::MAX)).round() as u8;
    Rgb {
        r: channel(color.r),
        g: channel(color.g),
        b: channel(color.b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn an_index_selects_a_color_of_xterm() {
        let style = testing::style();
        let color = |index| {
            let Rgb { r, g, b } = rgb(style.indexed(index, &Colors::default()));
            (r, g, b)
        };
        assert_eq!(style.indexed(1, &Colors::default()), style.ansi[1]);
        assert_eq!(color(16), (0, 0, 0));
        assert_eq!(color(21), (0, 0, 255));
        assert_eq!(color(208), (255, 135, 0));
        assert_eq!(color(231), (255, 255, 255));
        assert_eq!(color(232), (8, 8, 8));
        assert_eq!(color(255), (238, 238, 238));
    }

    #[test]
    fn a_program_can_replace_a_color() {
        let mut changed = Colors::default();
        changed[NamedColor::Background] = Some(Rgb { r: 1, g: 2, b: 3 });
        let color = testing::style().color(Color::Named(NamedColor::Background), &changed);
        assert_eq!(rgb(color), Rgb { r: 1, g: 2, b: 3 });
    }
}
