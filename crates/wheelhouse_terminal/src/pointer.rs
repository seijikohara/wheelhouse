//! The mouse: selection, links, reports to the program, and the wheel.

use std::time::Duration;

use alacritty_terminal::{
    grid::Scroll,
    index::{Point as Cell, Side},
    selection::SelectionType,
    term::{TermMode, cell::Hyperlink, viewport_to_point},
};
use gpui_kit::{
    Context, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, Task, Window, px,
};

use crate::{
    Terminal, TerminalEvent,
    keys::{self, Button, MouseAction},
};

/// The time between two steps while the user selects beyond the edge.
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(40);
/// The largest number of lines in one step.
const MAX_AUTOSCROLL: i32 = 10;
/// The addresses that a program can offer. Other addresses can start apps.
const LINK_SCHEMES: [&str; 2] = ["http://", "https://"];

/// The state of the mouse.
#[derive(Default)]
pub struct Pointer {
    /// The position of the pointer, unless it is outside of the view.
    hover: Option<Point<Pixels>>,
    drag: Option<Drag>,
    /// The last cell that the program received.
    reported: Option<Cell<usize>>,
    /// The part of a line that the wheel scrolled.
    wheel: Pixels,
    /// The link that a click opens.
    link: Option<Hyperlink>,
    autoscroll: Option<Task<()>>,
}

/// What a movement with a pressed button does.
#[derive(Clone, Copy)]
enum Drag {
    /// Extends the selection to the position.
    Select(Point<Pixels>),
    Report(Button),
}

impl Pointer {
    pub fn link(&self) -> Option<&Hyperlink> {
        self.link.as_ref()
    }
}

impl Terminal {
    /// Returns whether the program receives the mouse. The user can hold Shift to
    /// select text instead.
    pub(crate) fn has_mouse_reports(&self, modifiers: Modifiers) -> bool {
        self.screen.mode().intersects(TermMode::MOUSE_MODE) && !modifiers.shift && !self.is_ended()
    }

    pub(crate) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some((cell, side)) = self.cell_at(event.position) else {
            return;
        };
        if event.button == MouseButton::Left
            && event.modifiers.platform
            && let Some(link) = self.link_at(cell)
        {
            cx.emit(TerminalEvent::OpenLink(link.uri().to_owned().into()));
            return;
        }
        if self.has_mouse_reports(event.modifiers) {
            if let Some(button) = reported_button(event.button) {
                self.pointer.drag = Some(Drag::Report(button));
                self.report(MouseAction::Press(button), cell, event.modifiers, cx);
                // The view around the terminal must not open its menu.
                cx.stop_propagation();
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let point = viewport_to_point(self.screen.offset(), cell);
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3.. => SelectionType::Lines,
            _ if event.modifiers.alt => SelectionType::Block,
            _ => SelectionType::Simple,
        };
        if event.modifiers.shift && self.screen.selection().is_some() {
            self.screen.extend_selection(point, side);
        } else {
            self.screen.select(kind, point, side);
        }
        self.pointer.drag = Some(Drag::Select(event.position));
        cx.notify();
    }

    /// Handles a movement. The function receives movements outside of the view
    /// while the user holds a button.
    pub(crate) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        is_hovered: bool,
        cx: &mut Context<Self>,
    ) {
        // macOS does not announce a release above another app.
        if event.pressed_button.is_none() {
            self.pointer.drag = None;
        }
        let Some((cell, _)) = self.cell_at(event.position) else {
            return;
        };
        match self.pointer.drag {
            Some(Drag::Select(_)) => {
                self.pointer.drag = Some(Drag::Select(event.position));
                self.extend_to_pointer(cx);
                self.start_autoscroll(cx);
            }
            Some(Drag::Report(button)) => {
                self.report_move(Some(button), cell, event.modifiers, cx);
            }
            None if is_hovered && self.has_mouse_reports(event.modifiers) => {
                self.report_move(None, cell, event.modifiers, cx);
            }
            None => {}
        }
        self.pointer.hover = is_hovered.then_some(event.position);
        self.point_at_link(event.modifiers, cx);
    }

    pub(crate) fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.pointer.drag else {
            return;
        };
        match drag {
            Drag::Report(button) if reported_button(event.button) == Some(button) => {
                if let Some((cell, _)) = self.cell_at(event.position) {
                    self.report(MouseAction::Release(button), cell, event.modifiers, cx);
                }
            }
            Drag::Select(_) if event.button == MouseButton::Left => {}
            _ => return,
        }
        self.pointer.drag = None;
    }

    pub(crate) fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(geometry) = self.geometry else {
            return;
        };
        cx.stop_propagation();
        let height = geometry.cell.height;
        self.pointer.wheel += event.delta.pixel_delta(height).y;
        let lines = (self.pointer.wheel / height).trunc() as i32;
        if lines == 0 {
            return;
        }
        self.pointer.wheel -= height * lines as f32;
        let mode = self.screen.mode();
        if self.has_mouse_reports(event.modifiers) {
            let action = if lines > 0 {
                MouseAction::ScrollUp
            } else {
                MouseAction::ScrollDown
            };
            if let Some((cell, _)) = self.cell_at(event.position)
                && let Some(bytes) = keys::mouse(action, cell, event.modifiers, mode)
            {
                self.send(bytes.repeat(lines.unsigned_abs() as usize), cx);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) {
            // The alternate screen has no lines above, so the program scrolls.
            if mode.contains(TermMode::ALTERNATE_SCROLL) {
                self.send(keys::scroll(lines, mode), cx);
            }
        } else {
            self.screen.scroll(Scroll::Delta(lines));
            self.extend_to_pointer(cx);
            cx.notify();
        }
    }

    /// Marks the link below the pointer while the user holds ⌘.
    pub(crate) fn point_at_link(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        let link = self
            .pointer
            .hover
            .filter(|_| modifiers.platform)
            .and_then(|position| self.cell_at(position))
            .and_then(|(cell, _)| self.link_at(cell));
        if self.pointer.link != link {
            self.pointer.link = link;
            cx.notify();
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(Cell<usize>, Side)> {
        let (cell, is_right) = self.geometry?.cell_at(position, self.screen.cells());
        Some((cell, if is_right { Side::Right } else { Side::Left }))
    }

    fn link_at(&self, cell: Cell<usize>) -> Option<Hyperlink> {
        let point = viewport_to_point(self.screen.offset(), cell);
        self.screen.grid()[point].hyperlink().filter(|link| {
            LINK_SCHEMES
                .iter()
                .any(|scheme| link.uri().starts_with(scheme))
        })
    }

    fn report_move(
        &mut self,
        button: Option<Button>,
        cell: Cell<usize>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.pointer.reported != Some(cell) {
            self.report(MouseAction::Move(button), cell, modifiers, cx);
        }
    }

    fn report(
        &mut self,
        action: MouseAction,
        cell: Cell<usize>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.pointer.reported = Some(cell);
        if let Some(bytes) = keys::mouse(action, cell, modifiers, self.screen.mode()) {
            self.send(bytes, cx);
        }
    }

    fn extend_to_pointer(&mut self, cx: &mut Context<Self>) {
        if let Some(Drag::Select(position)) = self.pointer.drag
            && let Some((cell, side)) = self.cell_at(position)
        {
            let point = viewport_to_point(self.screen.offset(), cell);
            self.screen.extend_selection(point, side);
            cx.notify();
        }
    }

    /// Scrolls while the user selects beyond the top or the bottom.
    fn start_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.pointer.autoscroll.is_some() || self.autoscroll_lines() == 0 {
            return;
        }
        self.pointer.autoscroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_INTERVAL).await;
                let is_active = this.update(cx, |terminal, cx| {
                    let lines = terminal.autoscroll_lines();
                    if lines == 0 {
                        terminal.pointer.autoscroll = None;
                        return false;
                    }
                    terminal.screen.scroll(Scroll::Delta(lines));
                    terminal.extend_to_pointer(cx);
                    true
                });
                if !is_active.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Returns the lines for one step. More distance means more lines.
    fn autoscroll_lines(&self) -> i32 {
        let (Some(Drag::Select(position)), Some(geometry)) = (self.pointer.drag, self.geometry)
        else {
            return 0;
        };
        let bounds = geometry.bounds;
        let distance = if position.y < bounds.top() {
            bounds.top() - position.y
        } else if position.y > bounds.bottom() {
            bounds.bottom() - position.y
        } else {
            return 0;
        };
        let lines = (distance / geometry.cell.height) as i32;
        let direction = if distance > px(0.) { 1 } else { -1 };
        (lines + direction).clamp(-MAX_AUTOSCROLL, MAX_AUTOSCROLL)
    }
}

fn reported_button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Navigate(_) => None,
    }
}
