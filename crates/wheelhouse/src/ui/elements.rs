//! Small elements that several parts of the window share.

use std::ops::Range;

use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Div, ElementId, Entity, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Role, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, StyledText,
    TestSupportExt as _, Window, canvas,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        notification::{Notification, NotificationType},
        scroll::Scrollbar,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative,
};

use jiff::Timestamp;
use wheelhouse_insight::Health;

use crate::{
    assets::IconName,
    format,
    theme::{BODY, CAPTION, TITLE, health_color, lamp},
};

/// The widest line of an explanation in the middle of a page.
const EXPLANATION_WIDTH: f32 = 440.;
/// The widest line of a text. About 90 letters are easy to read.
const READING_WIDTH: f32 = 600.;
/// The share of the limit in percent from which the bar has another color.
const NEAR_LIMIT: u64 = 90;
const FACT_NAME_WIDTH: f32 = 88.;

/// Shows text in the font for code.
pub fn code(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .child(text.into())
}

/// Shows a text in which backticks mark names and commands.
pub fn prose(text: &str, cx: &App) -> StyledText {
    let mut plain = String::with_capacity(text.len());
    let mut marks = Vec::new();
    let mut start = None;
    for part in text.split_inclusive('`') {
        let (words, has_mark) = match part.strip_suffix('`') {
            Some(words) => (words, true),
            None => (part, false),
        };
        plain.push_str(words);
        if has_mark {
            match start.take() {
                Some(start) => marks.push(start..plain.len()),
                None => start = Some(plain.len()),
            }
        }
    }
    let style = HighlightStyle {
        background_color: Some(cx.theme().foreground.opacity(0.08)),
        ..HighlightStyle::default()
    };
    StyledText::new(plain).with_highlights(marks.into_iter().map(|mark| (mark, style)))
}

/// Returns the message of an error without the marks for code.
pub fn plain(error: &wheelhouse_core::Error) -> String {
    error.to_string().replace('`', "")
}

/// Shows secondary information.
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(CAPTION)
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// Shows an icon in the color of secondary information.
pub fn quiet_icon(icon: IconName, cx: &App) -> Icon {
    Icon::new(icon)
        .small()
        .text_color(cx.theme().muted_foreground)
}

/// Returns the shape of a state. Each state has another shape, because some people
/// cannot tell the colors apart.
pub fn state_shape(health: Health, cx: &App) -> Icon {
    let icon = match health {
        Health::Good | Health::Unknown => IconName::Circle,
        Health::Pending => IconName::Triangle,
        Health::Bad => IconName::Square,
        Health::Off => IconName::Minus,
    };
    Icon::new(icon)
        .size_2p5()
        .flex_none()
        .text_color(health_color(health, cx))
}

/// Shows a used amount in a bar. The line in the bar is the reserved amount, and its
/// end is the highest one.
pub fn load_bar(used: u64, request: Option<u64>, limit: Option<u64>, cx: &App) -> Div {
    let theme = cx.theme();
    let request = request.filter(|request| *request > 0);
    let limit = limit.filter(|limit| *limit > 0);
    // Without a limit, the end of the bar has no meaning, so it leaves some space.
    let end = limit
        .unwrap_or_else(|| used.max(request.unwrap_or(0)) * 5 / 4)
        .max(1);
    let share = |amount: u64| (amount as f32 / end as f32).min(1.);
    let color = match limit {
        Some(limit) if used >= limit * NEAR_LIMIT / 100 => theme.yellow,
        _ => theme.primary,
    };
    div()
        .relative()
        .h_1p5()
        .rounded_full()
        .bg(theme.muted)
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .rounded_full()
                .bg(color)
                .w(relative(share(used))),
        )
        .children(request.map(|request| {
            div()
                .absolute()
                .top(px(-2.))
                .bottom(px(-2.))
                .w_px()
                .bg(theme.foreground.opacity(0.5))
                .left(relative(share(request)))
        }))
}

/// Shows an explanation in the middle of a page without content.
pub struct Placeholder {
    icon: IconName,
    title: SharedString,
    explanation: Option<SharedString>,
    detail: Option<AnyElement>,
    actions: Vec<AnyElement>,
}

impl Placeholder {
    pub fn new(icon: IconName, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            explanation: None,
            detail: None,
            actions: Vec::new(),
        }
    }

    /// Explains why the page is empty, or what the user can do.
    pub fn explanation(mut self, text: impl Into<SharedString>) -> Self {
        self.explanation = Some(text.into());
        self
    }

    /// Adds an element below the explanation.
    pub fn detail(mut self, detail: impl IntoElement) -> Self {
        self.detail = Some(detail.into_any_element());
        self
    }

    /// Adds a button.
    pub fn action(mut self, button: impl IntoElement) -> Self {
        self.actions.push(button.into_any_element());
        self
    }

    pub fn render(self, cx: &App) -> Div {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(
                Icon::new(self.icon)
                    .size_8()
                    .text_color(cx.theme().muted_foreground.opacity(0.6)),
            )
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("placeholder-title")
                            .test_support()
                            .role(Role::Heading)
                            .aria_label(self.title.clone())
                            .text_size(TITLE)
                            .font_semibold()
                            .text_center()
                            .child(self.title),
                    )
                    .children(self.explanation.map(|text| {
                        div()
                            .max_w(px(EXPLANATION_WIDTH))
                            .text_size(BODY)
                            .line_height(relative(1.5))
                            .text_center()
                            .text_color(cx.theme().muted_foreground)
                            .child(text)
                    })),
            )
            .children(self.detail.map(|detail| {
                div()
                    .text_size(BODY)
                    .text_color(cx.theme().muted_foreground)
                    .child(detail)
            }))
            .when(!self.actions.is_empty(), |this| {
                this.child(h_flex().gap_2().pt_1().children(self.actions))
            })
    }
}

/// Shows that a page reads its content.
pub fn reading(text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .text_size(BODY)
        .text_color(cx.theme().muted_foreground)
        .child(Spinner::new().small())
        .child(text.into())
}

/// Shows the title of a part of a page.
pub fn heading(title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    div()
        .id(title.clone())
        .role(Role::Heading)
        .text_size(BODY)
        .font_semibold()
        .child(title)
}

/// Shows a text that a user reads as a whole.
pub fn paragraph(text: impl Into<SharedString>) -> Div {
    div()
        .max_w(px(READING_WIDTH))
        .text_size(BODY)
        .line_height(relative(1.5))
        .child(text.into())
}

/// Returns the first line of a part that the user can open. The caller adds the
/// other elements and the click handler.
pub fn disclosure(id: impl Into<ElementId>, is_open: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let (hover, active) = (theme.list_hover, theme.muted);
    let icon = if is_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_expanded(is_open)
        .focusable()
        .tab_stop(true)
        .w_full()
        .min_h_8()
        .gap_2()
        .px_1()
        .rounded(theme.radius)
        .text_size(BODY)
        .cursor_default()
        .hover(|this| this.bg(hover))
        .active(|this| this.bg(active))
        .focus_visible(|this| this.bg(hover))
        .child(quiet_icon(icon, cx).xsmall())
}

/// Shows names with their explanations in two columns.
pub fn facts(
    facts: impl IntoIterator<Item = (&'static str, SharedString)>,
    cx: &App,
) -> impl IntoElement {
    let color = cx.theme().muted_foreground;
    v_flex()
        .gap_2()
        .text_size(BODY)
        .line_height(relative(1.5))
        .children(facts.into_iter().map(|(name, text)| {
            h_flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .w(px(FACT_NAME_WIDTH))
                        .text_color(color)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(READING_WIDTH))
                        .child(text),
                )
        }))
}

/// Shows commands as in a terminal, with a button that copies them.
pub fn commands(id: impl Into<ElementId>, lines: &[String], cx: &App) -> Div {
    let text = lines.join("\n");
    let theme = cx.theme();
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .pl_3()
        .pr_1()
        .py_1()
        .rounded(theme.radius)
        .bg(theme.muted)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .py_1()
                .text_size(CAPTION)
                .line_height(relative(1.5))
                // A long option must not break at its hyphens.
                .children(lines.iter().map(|line| {
                    let words = line.split(' ').map(|word| div().child(word.to_owned()));
                    h_flex()
                        .font_family(theme.mono_font_family.clone())
                        .flex_wrap()
                        .gap_x_2()
                        .children(words)
                })),
        )
        .child(
            icon_button(id, IconName::Copy, "Copy the command")
                .on_click(move |_, window, cx| copy(text.clone(), "the command", window, cx)),
        )
}

/// Shows an important state with its icon. The text must also name the state.
pub fn banner(icon: IconName, color: Hsla, content: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(cx.theme().radius)
        .bg(color.opacity(0.09))
        .text_size(BODY)
        .line_height(relative(1.5))
        .child(
            div()
                .flex_none()
                .pt_0p5()
                .child(Icon::new(icon).small().text_color(color)),
        )
        .child(div().flex_1().min_w_0().child(content))
}

/// Names a connection that accepts every certificate.
pub const NO_VERIFICATION: &str = "does not verify the server";

/// Marks a connection that accepts every certificate. The text beside the mark or its
/// label must contain [`NO_VERIFICATION`].
pub fn no_verification_mark(cx: &App) -> Icon {
    Icon::new(IconName::ShieldAlert)
        .xsmall()
        .text_color(lamp(cx))
}

/// Shows that the page can be older than the cluster since the time of the last contact.
pub fn interruption(
    id: &'static str,
    since: Option<Timestamp>,
    error: &wheelhouse_core::Error,
    reconnect: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let since = since.map(format::time_of_day).unwrap_or_default();
    banner(
        IconName::TriangleAlert,
        lamp(cx),
        h_flex()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(format!("Not live since {since}"))
                    .child(caption(plain(error), cx).truncate()),
            )
            .child(
                Button::new(id)
                    .outline()
                    .small()
                    .label("Reconnect")
                    .on_click(reconnect),
            ),
        cx,
    )
}

/// Returns an area that scrolls, with the bar at its edge. The caller adds the
/// content. A handle can scroll to one of its children.
pub fn scroll_area(
    id: &'static str,
    handle: &ScrollHandle,
    content: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> impl IntoElement {
    let area = div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .track_scroll(handle);
    div()
        .relative()
        .size_full()
        .min_h_0()
        .child(content(area))
        .child(
            div()
                .absolute()
                .inset_0()
                .child(Scrollbar::vertical(handle)),
        )
}

/// Returns the limits of the size of an area that shares a space with a page. A small space
/// has a smaller upper limit, so the page keeps its smallest size.
pub fn size_beside(limits: (f32, f32), page: f32, space: Pixels) -> Range<Pixels> {
    let (least, most) = (px(limits.0), px(limits.1));
    least..most.min(space - px(page)).max(least)
}

/// Measures the width of the area around the element for a view. The columns of a list depend
/// on the width, which is known only after the layout. The area needs a relative position.
pub fn measure_width<V: 'static>(
    view: Entity<V>,
    known: fn(&V) -> Pixels,
    keep: fn(&mut V, Pixels),
) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let width = bounds.size.width;
            if known(view.read(cx)) != width {
                cx.defer(move |cx| {
                    view.update(cx, |view, cx| {
                        keep(view, width);
                        cx.notify();
                    });
                });
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Returns a button with only an icon. The tooltip and VoiceOver use `label`.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon))
        .accessibility_label(label.clone())
        .tooltip(label)
}

/// Copies a text, and confirms the copy.
pub fn copy(text: impl Into<String>, name: &str, window: &mut Window, cx: &mut App) {
    struct Copied;
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    window.push_notification(
        Notification::new()
            .id::<Copied>()
            .with_type(NotificationType::Success)
            .message(format!("Copied {name}")),
        cx,
    );
}
