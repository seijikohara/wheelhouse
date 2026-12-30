//! Tests of the view in a window.

mod input;
mod mouse;
mod output;

use std::{cell::RefCell, rc::Rc, time::Duration};

use alacritty_terminal::grid::Dimensions as _;
use gpui_kit::{
    AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    Pixels, Point, TestAppContext, VisualTestContext, component::Root, point, size,
};

use crate::{Terminal, TerminalEvent, screen::Cells, testing};

/// Longer than each delay of the view.
const LONG: Duration = Duration::from_millis(400);

/// A window with a terminal, and the events of the terminal.
struct Harness<'a> {
    terminal: Entity<Terminal>,
    events: Rc<RefCell<Vec<TerminalEvent>>>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Harness<'a> {
    /// Opens a window in which exactly these cells fit.
    fn new(cx: &'a mut TestAppContext, columns: usize, rows: usize) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::init(cx);
        });
        let mut content = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let terminal = cx.new(|cx| Terminal::new(testing::style(), window, cx));
            window.focus(&terminal.focus_handle(cx), cx);
            window.activate_window();
            content = Some(terminal.clone());
            Root::new(terminal, window, cx)
        });
        let terminal = content.unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update({
            let events = events.clone();
            let terminal = terminal.clone();
            move |_, cx| {
                cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
                    events.borrow_mut().push(event.clone());
                })
                .detach();
            }
        });
        let mut harness = Self {
            terminal,
            events,
            cx,
        };
        harness.resize(columns, rows);
        harness.wait(LONG);
        assert_eq!(harness.cells(), Cells::new(columns, rows));
        harness.events();
        harness
    }

    /// Changes the size of the window. The program receives the size later.
    fn resize(&mut self, columns: usize, rows: usize) {
        let geometry = self.terminal.read_with(self.cx, |view, _| view.geometry);
        let cell = geometry.unwrap().cell;
        // The view has a space of 8 pixels at each edge.
        let edge = gpui_kit::px(16.5);
        self.cx.simulate_resize(size(
            cell.width * columns as f32 + edge,
            cell.height * rows as f32 + edge,
        ));
        self.cx.run_until_parked();
    }

    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    fn cells(&self) -> Cells {
        self.terminal
            .read_with(self.cx, |view, _| view.screen.cells())
    }

    fn offset(&self) -> usize {
        self.terminal
            .read_with(self.cx, |view, _| view.screen.offset())
    }

    fn history(&self) -> usize {
        self.terminal
            .read_with(self.cx, |view, _| view.screen.term().history_size())
    }

    fn write(&mut self, output: &str) {
        self.terminal
            .update(self.cx, |view, cx| view.write(output.as_bytes(), cx));
        self.cx.run_until_parked();
    }

    fn text(&self) -> String {
        self.terminal.read_with(self.cx, |view, _| view.text())
    }

    fn selected(&self) -> Option<String> {
        self.terminal
            .read_with(self.cx, |view, _| view.selected_text())
    }

    /// Returns the events since the last call.
    fn events(&mut self) -> Vec<TerminalEvent> {
        self.events.take()
    }

    /// Returns the bytes that the program received since the last call.
    fn sent(&mut self) -> String {
        let bytes: Vec<u8> = self
            .events()
            .into_iter()
            .flat_map(|event| match event {
                TerminalEvent::Input(bytes) => bytes,
                event => panic!("unexpected event {event:?}"),
            })
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    /// Returns the position near the left edge of a cell.
    fn at(&self, row: usize, column: usize) -> Point<Pixels> {
        let geometry = self.terminal.read_with(self.cx, |view, _| view.geometry);
        let geometry = geometry.unwrap();
        let inset = point(geometry.cell.width * 0.2, geometry.cell.height * 0.5);
        geometry.position(row, column) + inset
    }

    fn click(&mut self, position: Point<Pixels>, count: usize, modifiers: Modifiers) {
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: count,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: count,
        });
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>, modifiers: Modifiers) {
        let button = MouseButton::Left;
        self.cx.simulate_mouse_down(from, button, modifiers);
        self.cx.simulate_mouse_move(to, button, modifiers);
        self.cx.simulate_mouse_up(to, button, modifiers);
    }
}
