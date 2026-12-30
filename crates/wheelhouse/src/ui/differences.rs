//! The lines that differ between two texts.

use gpui_kit::{
    AnyElement, App, AppContext as _, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, TestSupportExt as _,
    component::{
        ActiveTheme as _,
        diff::{Diff, DiffFile, DiffHunkSeparator, DiffState},
    },
    div, px,
};

use super::elements::caption;
use crate::{
    model::diff::{Document, diff},
    theme::CAPTION,
};

/// The height of a line of the differences in pixels.
const LINE: f32 = 20.;
/// The limits of the height of the differences.
const HEIGHTS: (f32, f32) = (64., 320.);

/// The texts before and after a change.
pub struct Differences {
    state: Entity<DiffState>,
    height: f32,
    has_names: bool,
}

impl Differences {
    pub fn new(documents: &[Document], cx: &mut App) -> Self {
        let mut height = 0;
        let files: Vec<DiffFile> = documents
            .iter()
            .filter_map(|document| {
                let patch = diff(&document.name, &document.before, &document.after)?;
                height += patch.height + 2;
                // The patch comes from the app, so it is always valid.
                DiffFile::parse(&patch.text).ok()
            })
            .flatten()
            .collect();
        Self {
            has_names: files.len() > 1,
            state: cx.new(|cx| DiffState::new(files, cx).with_context_lines(None)),
            height: (height as f32 * LINE).clamp(HEIGHTS.0, HEIGHTS.1),
        }
    }

    pub fn is_empty(&self, cx: &App) -> bool {
        self.state.read(cx).files().is_empty()
    }

    pub fn render(&self, cx: &App) -> AnyElement {
        if self.is_empty(cx) {
            return caption("The content does not change.", cx).into_any_element();
        }
        div()
            .id("differences")
            .test_support()
            .h(px(self.height))
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .text_size(CAPTION)
            .child(
                Diff::new(&self.state)
                    .size_full()
                    .header_visible(self.has_names)
                    .soft_wrap(true)
                    .hunk_separator(DiffHunkSeparator::Simple),
            )
            .into_any_element()
    }
}
