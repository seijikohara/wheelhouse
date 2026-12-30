//! Helpers for the tests.

use gpui_kit::{Hsla, hsla, px};

use crate::Style;

/// Returns a style in which each color is unique.
pub fn style() -> Style {
    let color = |index: usize| -> Hsla { hsla(index as f32 / 20., 0.5, 0.5, 1.) };
    Style {
        foreground: hsla(0., 0., 1., 1.),
        background: hsla(0., 0., 0., 1.),
        cursor: color(16),
        selection: color(17),
        ansi: std::array::from_fn(color),
        font_family: "Menlo".into(),
        font_size: px(10.),
    }
}

/// Returns numbers that are the same in each run.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Returns a number from 0 to `end`, without `end`.
    pub fn below(&mut self, end: usize) -> usize {
        // The xorshift generator of Marsaglia.
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}
