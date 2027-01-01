//! The view of the terminal.

use std::{collections::VecDeque, time::Duration};

use alacritty_terminal::{
    event::{Event, WindowSize},
    grid::{Dimensions as _, Scroll},
    term::TermMode,
};
use gpui_kit::{
    Bounds, ClipboardItem, Context, CursorStyle, EventEmitter, FocusHandle, Focusable, Hitbox,
    HitboxBehavior, InteractiveElement as _, IntoElement, KeyDownEvent, ModifiersChangedEvent,
    ParentElement as _, Pixels, Rems, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, canvas,
    component::{
        input::{Copy, Paste, SelectAll},
        scroll::Scrollbar,
    },
    div, px, relative, rems,
};

use crate::{
    Clear, KEY_CONTEXT, Style,
    frame::{Composition, Frame, View, cursor_position},
    input::TextInput,
    keys::{self, OptionKey},
    paint::{self, Geometry},
    pointer::Pointer,
    screen::{Cells, Screen},
    scroll::ScrollHandle,
    style,
};

/// The bytes that the view interprets at once. The work takes a few
/// milliseconds, so the window stays responsive during long output.
const SLICE: usize = 256 * 1024;
/// The time between two slices, in which the window can draw and receive input.
const SLICE_INTERVAL: Duration = Duration::from_millis(4);
/// The time without a change of the size before the program receives the size.
const RESIZE_DELAY: Duration = Duration::from_millis(50);
/// The longest time in which a program can hide an unfinished update.
const UPDATE_LIMIT: Duration = Duration::from_millis(150);
/// The number of characters of a title. A program can send any number.
const MAX_TITLE: usize = 256;
/// The height of the message about the end of the program.
const END_HEIGHT: Pixels = px(28.);
/// The size of the messages of the view. The size follows the text size of the window.
const MESSAGE_SIZE: Rems = rems(0.71875);

/// A request of a terminal to its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// The program receives these bytes.
    Input(Vec<u8>),
    /// The program receives this size. The first event follows the first layout.
    Resized {
        /// The number of characters in a row.
        columns: u16,
        /// The number of rows.
        rows: u16,
    },
    /// The program selected a title. An empty text selects the original title.
    Title(SharedString),
    /// The program wants the attention of the user.
    Bell,
    /// The user opened a link. The address starts with `http://` or `https://`,
    /// and the program selected it.
    OpenLink(SharedString),
}

/// Shows the output of a program and sends the input of the user.
pub struct Terminal {
    pub(crate) screen: Screen,
    style: Style,
    option_key: OptionKey,
    pub(crate) focus: FocusHandle,
    pub(crate) geometry: Option<Geometry>,
    /// The output that the screen does not show yet.
    queue: VecDeque<u8>,
    /// The number of bytes that the view can still interpret in this slice.
    budget: usize,
    refill: Option<Task<()>>,
    update_limit: Option<Task<()>>,
    /// The size that the program received.
    reported: Option<Cells>,
    /// The size that the program receives if it does not change again.
    resizing: Option<(Cells, Task<()>)>,
    /// The message about the end of the program.
    end: Option<SharedString>,
    composition: Option<Composition>,
    pub(crate) pointer: Pointer,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Terminal")
            .field("cells", &self.screen.cells())
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Terminal {
    /// Creates a terminal without text.
    pub fn new(style: Style, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let subscriptions = [
            // GPUI announces both changes also when the window becomes active or
            // inactive.
            cx.on_focus(&focus, window, |terminal, _, cx| {
                terminal.report_focus(true, cx);
            }),
            cx.on_blur(&focus, window, |terminal, _, cx| {
                terminal.compose(None, cx);
                terminal.report_focus(false, cx);
            }),
        ];
        Self {
            screen: Screen::new(Cells::INITIAL),
            style,
            option_key: OptionKey::default(),
            focus,
            geometry: None,
            queue: VecDeque::new(),
            budget: SLICE,
            refill: None,
            update_limit: None,
            reported: None,
            resizing: None,
            end: None,
            composition: None,
            pointer: Pointer::default(),
            scroll: ScrollHandle::default(),
            _subscriptions: subscriptions,
        }
    }

    /// Adds the output of the program.
    ///
    /// The terminal interprets long output in slices, so [`Self::text`] can
    /// contain the end of the output some milliseconds later.
    pub fn write(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.queue.extend(bytes);
        self.interpret(cx);
    }

    /// Shows that the program ended. The text stays readable.
    ///
    /// The terminal sends no more input and no more sizes.
    pub fn end(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.end = Some(message);
        self.composition = None;
        cx.notify();
    }

    /// Changes the colors and the font.
    pub fn set_style(&mut self, style: Style, cx: &mut Context<Self>) {
        self.style = style;
        cx.notify();
    }

    /// Changes the effect of ⌥ on the next keys.
    pub fn set_option_key(&mut self, option_key: OptionKey) {
        self.option_key = option_key;
    }

    /// Returns the selected text, or `None` if the user selected nothing.
    pub fn selected_text(&self) -> Option<String> {
        self.screen.selected_text()
    }

    /// Returns the text of the screen and of the lines above the screen.
    pub fn text(&self) -> String {
        self.screen.text()
    }

    /// Removes the output above the line with the cursor. The screen of a
    /// program such as `vim` stays the same.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.screen.clear();
        cx.notify();
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.end.is_some()
    }

    pub(crate) fn composition(&self) -> Option<&Composition> {
        self.composition.as_ref()
    }

    /// Shows text that the input method has not finished.
    pub(crate) fn compose(&mut self, composition: Option<Composition>, cx: &mut Context<Self>) {
        self.composition = composition;
        cx.notify();
    }

    /// Sends input of the user, and shows the end of the output.
    pub(crate) fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() || self.is_ended() {
            return;
        }
        self.screen.clear_selection();
        self.screen.scroll(Scroll::Bottom);
        self.send(bytes, cx);
        cx.notify();
    }

    /// Sends bytes that are not text of the user, such as a mouse report.
    pub(crate) fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !bytes.is_empty() && !self.is_ended() {
            cx.emit(TerminalEvent::Input(bytes));
        }
    }

    pub(crate) fn paste_item(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) {
        if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            self.input(keys::paste(&text, self.screen.mode()), cx);
        }
    }

    /// Returns the position for the window of the input method.
    pub(crate) fn input_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let geometry = self.geometry?;
        let (row, column) = match &self.composition {
            Some(composition) => composition.position(index, &self.screen)?,
            None => cursor_position(&self.screen)?,
        };
        Some(Bounds::new(geometry.position(row, column), geometry.cell))
    }

    fn report_focus(&mut self, is_focused: bool, cx: &mut Context<Self>) {
        if self.screen.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.send(keys::focus(is_focused), cx);
        }
        cx.notify();
    }

    /// Interprets the next slice of the output.
    fn interpret(&mut self, cx: &mut Context<Self>) {
        let count = self.queue.len().min(self.budget);
        let bytes: Vec<u8> = self.queue.drain(..count).collect();
        self.budget -= count;
        let events = self.screen.write(&bytes);
        self.handle(events, cx);
        if !self.screen.is_updating() {
            self.update_limit = None;
        } else if self.update_limit.is_none() {
            self.update_limit = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UPDATE_LIMIT).await;
                this.update(cx, |terminal, cx| {
                    let events = terminal.screen.finish_update();
                    terminal.handle(events, cx);
                    terminal.update_limit = None;
                })
                .ok();
            }));
        }
        if self.refill.is_none() {
            self.refill = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLICE_INTERVAL).await;
                this.update(cx, |terminal, cx| {
                    terminal.refill = None;
                    terminal.budget = SLICE;
                    if !terminal.queue.is_empty() {
                        terminal.interpret(cx);
                    }
                })
                .ok();
            }));
        }
    }

    /// Answers the program and informs the owner. A program can send thousands
    /// of equal requests, so the owner receives one event of each kind.
    fn handle(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let mut answer = String::new();
        let mut title = None;
        let mut has_bell = false;
        for event in events {
            match event {
                Event::PtyWrite(text) => answer.push_str(&text),
                Event::ColorRequest(index, format) => {
                    let color = self.style.indexed(index, self.screen.term().colors());
                    answer.push_str(&format(style::rgb(color)));
                }
                Event::TextAreaSizeRequest(format) => {
                    answer.push_str(&format(self.window_size()));
                }
                Event::Title(text) => {
                    let characters = text.chars().filter(|character| !character.is_control());
                    title = Some(characters.take(MAX_TITLE).collect());
                }
                Event::ResetTitle => title = Some(String::new()),
                Event::Bell => has_bell = true,
                // The other events are about features that the view does not use.
                _ => {}
            }
        }
        self.send(answer.into_bytes(), cx);
        if let Some(title) = title {
            cx.emit(TerminalEvent::Title(title.into()));
        }
        if has_bell {
            cx.emit(TerminalEvent::Bell);
        }
        cx.notify();
    }

    fn window_size(&self) -> WindowSize {
        let cells = self.screen.cells();
        let cell = self
            .geometry
            .map(|geometry| geometry.cell)
            .unwrap_or_default();
        WindowSize {
            num_lines: cells.rows as u16,
            num_cols: cells.columns as u16,
            cell_width: cell.width.as_f32().round() as u16,
            cell_height: cell.height.as_f32().round() as u16,
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mode = self.screen.mode();
        // A program on the alternate screen has no lines above the screen.
        let scroll = match keystroke.key.as_str() {
            _ if !keystroke.modifiers.shift || mode.contains(TermMode::ALT_SCREEN) => None,
            "pageup" => Some(Scroll::PageUp),
            "pagedown" => Some(Scroll::PageDown),
            "home" => Some(Scroll::Top),
            "end" => Some(Scroll::Bottom),
            _ => None,
        };
        if let Some(scroll) = scroll {
            self.screen.scroll(scroll);
            cx.notify();
        } else if let Some(bytes) = keys::encode(keystroke, mode, self.option_key) {
            self.input(bytes, cx);
        } else {
            // The input method receives the key.
            return;
        }
        cx.stop_propagation();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(&item, cx);
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.screen.select_all();
        cx.notify();
    }
}

impl Terminal {
    /// Prepares the picture for the bounds of the view.
    fn layout(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Frame, Geometry) {
        let geometry = Geometry::new(bounds, &self.style, window);
        self.geometry = Some(geometry);
        if geometry.has_space() {
            self.resize(geometry.cells(), cx);
        }
        if let Some(offset) = self.scroll.take_request() {
            let change = offset as i32 - self.screen.offset() as i32;
            self.screen.scroll(Scroll::Delta(change));
        }
        self.scroll.set(
            bounds,
            geometry.cell.height,
            self.screen.term().history_size(),
            self.screen.offset(),
        );
        let is_focused = self.focus.is_focused(window) && window.is_window_active();
        let frame = Frame::new(
            &self.screen,
            View {
                style: &self.style,
                is_focused,
                link: self.pointer.link(),
                composition: self.composition.as_ref(),
            },
        );
        (frame, geometry)
    }

    /// Changes the size after a short time without another change. The screen
    /// changes together with the program, so the output always fits.
    fn resize(&mut self, cells: Cells, cx: &mut Context<Self>) {
        if self.reported == Some(cells) {
            self.resizing = None;
            return;
        }
        if let Some((next, _)) = &self.resizing
            && *next == cells
        {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_DELAY).await;
            this.update(cx, |terminal, cx| {
                terminal.resizing = None;
                terminal.reported = Some(cells);
                terminal.screen.resize(cells);
                if !terminal.is_ended() {
                    cx.emit(TerminalEvent::Resized {
                        columns: cells.columns as u16,
                        rows: cells.rows as u16,
                    });
                }
                cx.notify();
            })
            .ok();
        });
        self.resizing = Some((cells, task));
    }

    /// Returns the element that draws the cells and receives the input.
    fn canvas(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let terminal = cx.entity();
        let painter = terminal.clone();
        canvas(
            move |bounds, window, cx| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let picture =
                    terminal.update(cx, |terminal, cx| terminal.layout(bounds, window, cx));
                (hitbox, picture)
            },
            move |bounds, (hitbox, (frame, geometry)), window, cx| {
                let terminal = painter.read(cx);
                let style = terminal.style.clone();
                let focus = terminal.focus.clone();
                window.set_cursor_style(terminal.cursor_style(window), &hitbox);
                window.handle_input(&focus, TextInput(painter.clone()), cx);
                painter.update(cx, |_, cx| listen(hitbox, window, cx));
                let mask = Some(gpui_kit::ContentMask { bounds });
                window.with_content_mask(mask, |window| {
                    paint::paint(frame, &geometry, &style, window, cx);
                });
            },
        )
        .w_full()
        .flex_1()
        .min_h_0()
    }

    fn cursor_style(&self, window: &Window) -> CursorStyle {
        if self.pointer.link().is_some() {
            CursorStyle::PointingHand
        } else if self.has_mouse_reports(window.modifiers()) {
            CursorStyle::Arrow
        } else {
            CursorStyle::IBeam
        }
    }

    /// Returns a short text at the bottom of the view.
    fn message(&self, text: SharedString) -> gpui_kit::Div {
        div()
            .flex_none()
            .px_2()
            .truncate()
            .text_size(MESSAGE_SIZE)
            .line_height(END_HEIGHT)
            .text_color(self.style.foreground)
            .bg(self.style.background)
            .child(text)
    }
}

/// Handles the mouse, also outside of the view while the user holds a button.
fn listen(hitbox: Hitbox, window: &mut Window, cx: &mut Context<Terminal>) {
    let move_listener = cx.listener(move |terminal, event, window, cx| {
        terminal.mouse_move(event, hitbox.is_hovered(window), cx);
    });
    window.on_mouse_event(move |event, phase, window, cx| {
        if phase.bubble() {
            move_listener(event, window, cx);
        }
    });
    let up_listener = cx.listener(|terminal, event, _, cx| terminal.mouse_up(event, cx));
    window.on_mouse_event(move |event, phase, window, cx| {
        if phase.capture() {
            up_listener(event, window, cx);
        }
    });
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let thumb = self.style.foreground;
        let border = self.style.foreground.opacity(0.15);
        let link = self.pointer.link().map(|link| link.uri().to_owned());
        div()
            .id("terminal")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .role(Role::Terminal)
            .aria_label("Terminal")
            .aria_value(self.screen.visible_text())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(self.style.background)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|terminal, _: &Clear, _, cx| terminal.clear(cx)))
            .on_key_down(cx.listener(|terminal, event, _, cx| terminal.key_down(event, cx)))
            .on_modifiers_changed(
                cx.listener(|terminal, event: &ModifiersChangedEvent, _, cx| {
                    terminal.point_at_link(event.modifiers, cx);
                }),
            )
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(|terminal, event, _, cx| terminal.wheel(event, cx)))
            .child(self.canvas(cx))
            .child(Scrollbar::vertical(&self.scroll).styles(|styles| {
                styles
                    .thumb(|style| style.bg(thumb.opacity(0.3)))
                    .thumb_hover(|style| style.bg(thumb.opacity(0.45)))
                    .thumb_active(|style| style.bg(thumb.opacity(0.6)))
            }))
            // The address shows the destination, because a program can select
            // any text for a link.
            .children(link.map(|link| {
                self.message(link.into())
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .max_w(relative(0.8))
                    .border_1()
                    .border_color(border)
            }))
            .children(self.end.clone().map(|message| {
                self.message(message.clone())
                    .id("end")
                    .role(Role::Status)
                    .aria_label(message)
                    .border_t_1()
                    .border_color(border)
            }))
    }
}
