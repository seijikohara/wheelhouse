//! Text from the keyboard and from input methods.

use std::ops::Range;

use gpui_kit::{
    App, Bounds, ClipboardItem, Entity, InputHandler, Pixels, Point, UTF16Selection, Window,
};

use crate::{Terminal, frame::Composition};

/// Receives text for the terminal from macOS.
#[derive(Debug)]
pub struct TextInput(pub Entity<Terminal>);

impl InputHandler for TextInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let composition = self.0.read(cx).composition();
        Some(UTF16Selection {
            range: composition.map_or(0..0, |text| text.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let composition = self.0.read(cx).composition()?;
        Some(0..composition.text.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        // The program owns the text, so the input method cannot read it.
        None
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |terminal, cx| {
            terminal.compose(None, cx);
            terminal.input(text.replace('\n', "\r").into_bytes(), cx);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        let composition = (!text.is_empty()).then(|| Composition {
            text: text.to_owned(),
            selection: selection.unwrap_or_default(),
        });
        self.0
            .update(cx, |terminal, cx| terminal.compose(composition, cx));
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.0.update(cx, |terminal, cx| terminal.compose(None, cx));
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut App) {
        self.0
            .update(cx, |terminal, cx| terminal.paste_item(&item, cx));
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.read(cx).input_bounds(range.start)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&mut self, _: &mut Window, cx: &mut App) -> bool {
        !self.0.read(cx).is_ended()
    }

    /// Repeats a character while the user holds a key, instead of offering
    /// accents. Editors such as `vim` need the repetition.
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}
