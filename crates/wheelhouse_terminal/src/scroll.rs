//! The position of the visible lines, for the scrollbar.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{Bounds, Pixels, Point, Size, component::scroll::ScrollbarHandle, point, px, size};

/// Shares the position between the view and the scrollbar.
#[derive(Clone, Default)]
pub struct ScrollHandle(Rc<Cell<Position>>);

#[derive(Clone, Copy, Default)]
struct Position {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    /// The number of lines above the screen.
    history: usize,
    /// The number of lines between the last line and the lowest visible line.
    offset: usize,
    /// The offset that the user selected with the scrollbar.
    requested: Option<usize>,
}

impl ScrollHandle {
    /// Returns the offset that the user selected since the last call.
    pub fn take_request(&self) -> Option<usize> {
        let mut position = self.0.get();
        let requested = position.requested.take();
        self.0.set(position);
        requested
    }

    pub fn set(&self, bounds: Bounds<Pixels>, line_height: Pixels, history: usize, offset: usize) {
        self.0.set(Position {
            bounds,
            line_height,
            history,
            offset,
            requested: None,
        });
    }
}

impl ScrollbarHandle for ScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.get().bounds
    }

    fn offset(&self) -> Point<Pixels> {
        let position = self.0.get();
        let offset = position.requested.unwrap_or(position.offset);
        let above = position.history.saturating_sub(offset);
        point(px(0.), -position.line_height * above as f32)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut position = self.0.get();
        if position.line_height > px(0.) {
            let above = (-offset.y / position.line_height).round().max(0.) as usize;
            position.requested = Some(position.history.saturating_sub(above));
            self.0.set(position);
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        let position = self.0.get();
        let view = position.bounds.size;
        size(
            view.width,
            view.height + position.line_height * position.history as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scrollbar_selects_a_line() {
        let handle = ScrollHandle::default();
        let bounds = Bounds::new(Point::default(), size(px(100.), px(50.)));
        handle.set(bounds, px(10.), 20, 0);
        assert_eq!(handle.content_size(), size(px(100.), px(250.)));
        assert_eq!(handle.offset().y, px(-200.));
        assert_eq!(handle.take_request(), None);

        handle.set_offset(point(px(0.), px(-51.)));
        assert_eq!(handle.offset().y, px(-50.));
        assert_eq!(handle.take_request(), Some(15));
        assert_eq!(handle.take_request(), None);
    }
}
