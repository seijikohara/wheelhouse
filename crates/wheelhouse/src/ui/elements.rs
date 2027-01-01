//! Small elements that several parts of the window share.

use std::{
    hash::{DefaultHasher, Hash as _, Hasher as _},
    ops::Range,
    panic::Location,
};

use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Div, ElementId, Entity, HighlightStyle, Hsla,
    InteractiveElement, Interactivity, IntoElement, MouseButton, ParentElement as _, Pixels, Role,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText,
    TestSupportExt as _, Text, Window, canvas,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
        alert::{Alert, AlertVariant},
        button::{Button, ButtonVariants as _},
        clipboard::Clipboard,
        description_list::DescriptionList,
        empty::{
            Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant,
            EmptyTitle,
        },
        h_flex,
        input::{Editor, EditorState},
        notification::NotificationType,
        scroll::Scrollbar,
        spinner::Spinner,
        tab::Tab,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative, text, transparent_black,
};

use jiff::Timestamp;
use wheelhouse_insight::Health;

use super::notices::notification;
use crate::{
    assets::IconName,
    format,
    theme::{BODY, CAPTION, TITLE, health_color, lamp, text_width},
};

/// The widest line of an explanation in the middle of a page.
const EXPLANATION_WIDTH: f32 = 440.;
/// The widest line of a text. About 90 letters are easy to read.
const READING_WIDTH: f32 = 600.;
/// The share of the limit in percent from which the bar has another color.
const NEAR_LIMIT: u64 = 90;
/// The width of the names, with the space before the values.
const FACT_NAME_WIDTH: f32 = 124.;

/// Creates a text that VoiceOver reads, unless the text is empty. GPUI creates no accessibility
/// node for a plain string.
///
/// The place of the call identifies the text. A call that runs several times needs a parent
/// with a different ID each time. The functions below that show a text have the same rule.
#[track_caller]
fn readable(text: impl Into<SharedString>) -> Text {
    let text = text.into();
    if text.is_empty() {
        Text::new_inaccessible(text)
    } else {
        Text::new(ElementId::CodeLocation(*Location::caller()), text)
    }
}

/// Gives a button a description for VoiceOver.
pub trait Described {
    /// Sets the text that VoiceOver reads after the name.
    fn accessibility_description(self, description: impl Into<SharedString>) -> Self;
}

impl Described for Button {
    fn accessibility_description(mut self, description: impl Into<SharedString>) -> Self {
        // The button of the library has no such method. Its tooltip also sets the
        // description, but the tooltip is visible.
        struct Node<'a>(&'a mut Button);

        impl InteractiveElement for Node<'_> {
            fn interactivity(&mut self) -> &mut Interactivity {
                self.0.interactivity()
            }
        }

        impl StatefulInteractiveElement for Node<'_> {}

        Node(&mut self).aria_description(description);
        self
    }
}

/// Returns the description of an element that opens and closes. macOS has no attribute for
/// `aria_expanded`, so VoiceOver reads only a text.
pub fn open_state(is_open: bool) -> &'static str {
    if is_open { "Expanded" } else { "Collapsed" }
}

/// Shows text in the font for code.
#[track_caller]
pub fn code(text: impl Into<SharedString>, cx: &App) -> Div {
    code_style(cx).child(readable(text))
}

/// Creates a [`code`] inside an element with a name, such as a button or a row.
///
/// VoiceOver reads only the name and the description of such an element. The caller adds the
/// text to one of them.
pub fn button_code(text: impl Into<SharedString>, cx: &App) -> Div {
    code_style(cx).child(text.into())
}

fn code_style(cx: &App) -> Div {
    div().font_family(cx.theme().mono_font_family.clone())
}

/// Shows an editor for code in the space of its parent.
///
/// The usual text size of the library is a number of pixels, so it does not follow the
/// settings.
pub fn code_editor(state: &Entity<EditorState>) -> Editor {
    Editor::new(state)
        .appearance(false)
        .h_full()
        .text_size(BODY)
}

/// Shows a text in which backticks mark names and commands.
#[track_caller]
pub fn prose(text: &str, cx: &App) -> Stateful<Div> {
    let id = ElementId::CodeLocation(*Location::caller());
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
    let plain = SharedString::from(plain);
    let marks = marks.into_iter().map(|mark| (mark, style));
    div()
        .id(id)
        .role(Role::Label)
        .aria_value(plain.clone())
        .child(StyledText::new(plain).with_highlights(marks))
}

/// Returns the message of an error without the marks for code.
pub fn plain(error: &wheelhouse_core::Error) -> String {
    error.to_string().replace('`', "")
}

/// Shows secondary information.
#[track_caller]
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    caption_style(cx).child(readable(text))
}

/// Creates a [`caption`] inside an element with a name, such as a button or a row. The caller
/// adds the text to the name or to the description.
pub fn button_caption(text: impl Into<SharedString>, cx: &App) -> Div {
    caption_style(cx).child(text.into())
}

fn caption_style(cx: &App) -> Div {
    div()
        .text_size(CAPTION)
        .text_color(cx.theme().muted_foreground)
}

/// Shows the number of the problems.
pub fn count_tag(count: usize, cx: &App) -> Tag {
    let background = lamp(cx).opacity(0.22);
    Tag::custom(background, cx.theme().foreground, transparent_black())
        .small()
        .flex_none()
        .text_size(CAPTION)
        .child(format::digits(count))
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

/// Returns the meaning of the other color of a bar, if the used amount is near the limit.
pub fn limit_warning(used: u64, limit: Option<u64>) -> Option<&'static str> {
    let limit = limit.filter(|limit| *limit > 0)?;
    (used >= limit * NEAR_LIMIT / 100).then_some("Near the limit")
}

/// Shows a used amount in words. VoiceOver also reads the meaning of the color of its bar.
pub fn used_amount(
    text: impl Into<SharedString>,
    used: u64,
    limit: Option<u64>,
) -> impl IntoElement {
    let text = text.into();
    div()
        .id("used-amount")
        .role(Role::Label)
        .aria_value(text.clone())
        .when_some(limit_warning(used, limit), |this, warning| {
            this.aria_description(warning)
        })
        .child(text)
}

/// Shows a used amount in a bar. The line in the bar is the reserved amount, and its
/// end is the highest one.
///
/// The component `Progress` has no mark for the reserved amount.
pub fn load_bar(used: u64, request: Option<u64>, limit: Option<u64>, cx: &App) -> Div {
    let theme = cx.theme();
    let request = request.filter(|request| *request > 0);
    let limit = limit.filter(|limit| *limit > 0);
    // Without a limit, the end of the bar has no meaning, so it leaves some space.
    let end = limit
        .unwrap_or_else(|| used.max(request.unwrap_or(0)) * 5 / 4)
        .max(1);
    let share = |amount: u64| (amount as f32 / end as f32).min(1.);
    let color = match limit_warning(used, limit) {
        Some(_) => theme.yellow,
        None => theme.primary,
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

/// Shows in the middle of a page that it has no content. The caller adds the buttons
/// with [`empty_actions`].
pub fn empty(icon: IconName, title: impl Into<SharedString>) -> Empty {
    Empty::new().size_full().header(empty_header(icon, title))
}

/// Explains in the middle of a page why the page is empty, or what the user can do.
pub fn explained(
    icon: IconName,
    title: impl Into<SharedString>,
    explanation: impl Into<SharedString>,
) -> Empty {
    let explanation = EmptyDescription::new()
        .text_size(BODY)
        .child(text!(explanation));
    let header = empty_header(icon, title).description(explanation);
    Empty::new().size_full().header(header)
}

fn empty_header(icon: IconName, title: impl Into<SharedString>) -> EmptyHeader {
    let title = title.into();
    // The component gives the title no role, so VoiceOver would not know the heading.
    let heading = div()
        .id("empty-title")
        .test_support()
        .role(Role::Heading)
        .aria_label(title.clone())
        .child(title);
    EmptyHeader::new()
        .max_w(text_width(EXPLANATION_WIDTH))
        .media(
            EmptyMedia::new()
                .with_variant(EmptyMediaVariant::Icon)
                .child(Icon::new(icon)),
        )
        .title(EmptyTitle::new().text_size(TITLE).child(heading))
}

/// Returns the buttons and the other elements below the explanation of an empty page.
pub fn empty_actions(content: impl IntoElement) -> EmptyContent {
    EmptyContent::new()
        .max_w(text_width(EXPLANATION_WIDTH))
        .text_size(BODY)
        .child(content)
}

/// Shows that a page reads its content.
#[track_caller]
pub fn reading(text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .text_size(BODY)
        .text_color(cx.theme().muted_foreground)
        .child(Spinner::new().small())
        .child(readable(text))
}

/// Shows the title of a part of a page.
pub fn heading(title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    div()
        .id(title.clone())
        .role(Role::Heading)
        .aria_label(title.clone())
        .text_size(BODY)
        .font_semibold()
        .child(title)
}

/// Shows a text that a user reads as a whole.
#[track_caller]
pub fn paragraph(text: impl Into<SharedString>) -> Div {
    paragraph_style().child(readable(text))
}

/// Creates a [`paragraph`] inside an element with a name. The caller adds the text to the name.
pub fn group_paragraph(text: impl Into<SharedString>) -> Div {
    paragraph_style().child(text.into())
}

/// Creates a [`paragraph`] with a role and an ID. The text is the name of the element.
pub fn named_paragraph(
    id: &'static str,
    role: Role,
    text: impl Into<SharedString>,
) -> impl IntoElement {
    let text = text.into();
    group_paragraph(text.clone())
        .id(id)
        .test_support()
        .role(role)
        .aria_label(text)
}

fn paragraph_style() -> Div {
    div()
        .max_w(text_width(READING_WIDTH))
        .text_size(BODY)
        .line_height(relative(1.5))
}

/// Returns the button that opens and closes the content of a `Collapsible`. The button
/// shows `content`, and `label` must contain its text. The caller adds the click handler.
pub fn disclosure(
    id: impl Into<ElementId>,
    is_open: bool,
    label: impl Into<SharedString>,
    content: impl IntoElement,
    cx: &App,
) -> Button {
    let icon = if is_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    Button::new(id)
        .ghost()
        .small()
        .h_auto()
        .w_full()
        .min_h_8()
        .px_1()
        .aria_expanded(is_open)
        .accessibility_label(label)
        .accessibility_description(open_state(is_open))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .text_size(BODY)
                .child(quiet_icon(icon, cx).xsmall().flex_none())
                .child(content),
        )
}

/// A name with its value.
pub struct Fact {
    name: &'static str,
    value: AnyElement,
}

/// Returns a name with its value for [`facts`]. The value needs its own node for VoiceOver.
pub fn fact(name: &'static str, value: impl IntoElement) -> Fact {
    let value = value.into_any_element();
    Fact { name, value }
}

/// Shows names with their values in two columns.
#[track_caller]
pub fn facts(facts: impl IntoIterator<Item = Fact>) -> Stateful<Div> {
    let id = ElementId::CodeLocation(*Location::caller());
    let list = DescriptionList::horizontal()
        .large()
        .columns(1)
        .bordered(false)
        .label_width(text_width(FACT_NAME_WIDTH));
    let text_style = |element: Div| element.text_size(BODY).line_height(relative(1.45));
    let facts = facts.into_iter().enumerate();
    let list = facts.fold(list, |list, (index, Fact { name, value })| {
        let name = text!(id = ("name", index), name);
        let value = div().max_w(text_width(READING_WIDTH)).child(value);
        list.item(
            text_style(div()).pr_2().child(name).into_any_element(),
            text_style(value).id(("value", index)).into_any_element(),
            1,
        )
    });
    div().id(id).child(list)
}

/// Shows commands as in a terminal, with a button that copies them.
pub fn commands(id: impl Into<ElementId>, lines: &[String], cx: &App) -> Stateful<Div> {
    let id = id.into();
    let text = lines.join("\n");
    let theme = cx.theme();
    h_flex()
        .id((id.clone(), "lines"))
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
                .children(lines.iter().enumerate().map(|(index, line)| {
                    let words = line.split(' ').map(|word| div().child(word.to_owned()));
                    h_flex()
                        .id(("line", index))
                        .role(Role::Label)
                        .aria_value(line.clone())
                        .font_family(theme.mono_font_family.clone())
                        .flex_wrap()
                        .gap_x_2()
                        .children(words)
                })),
        )
        .child(copy_button(id, text, "the command"))
}

/// Shows an important state. The text must also name the state.
pub fn alert(
    id: impl Into<ElementId>,
    icon: IconName,
    variant: AlertVariant,
    text: impl Into<SharedString>,
) -> impl IntoElement + Styled {
    let text = text.into();
    let alert = Alert::new("alert", text.clone()).with_variant(variant);
    alert_part(id, icon, text, alert)
}

/// Shows an important state with the details below its title.
pub fn titled_alert(
    id: &'static str,
    icon: IconName,
    variant: AlertVariant,
    title: String,
    lines: &[String],
) -> impl IntoElement + Styled + use<> {
    let label = format!("{title}. {}", lines.join(". "));
    let alert = Alert::new("alert", lines.join("\n"))
        .with_variant(variant)
        .title(title);
    alert_part(id, icon, label, alert)
}

fn alert_part(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    alert: Alert,
) -> impl IntoElement + Styled {
    // The part has no role, so VoiceOver reads only the component inside. The label
    // identifies the part in the tests.
    div()
        .id(id)
        .test_support()
        .aria_label(label)
        .flex_none()
        .child(
            alert
                .small()
                .icon(Icon::new(icon))
                .text_size(BODY)
                .line_height(relative(1.5)),
        )
}

/// Shows an important state with its buttons. The text must also name the state.
///
/// The component `Alert` accepts only a text as its content, so a message with buttons
/// cannot use the component.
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
                    .child(text!(format!("Not live since {since}")))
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

/// Returns a tab that the user can close. The user sees `mark` before the name, and `marks`
/// after the name.
pub fn closing_tab(
    name: impl Into<SharedString>,
    mark: impl IntoElement,
    marks: impl IntoIterator<Item = AnyElement>,
    close: Button,
) -> Tab {
    // A press on the button must not move the focus to the tab.
    let close = div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(close.xsmall());
    let name = name.into();
    Tab::new()
        .aria_label(name.clone())
        .child(div().min_w_0().truncate().text_size(BODY).child(name))
        .prefix(mark)
        .suffix(h_flex().flex_none().gap_1p5().children(marks).child(close))
}

/// Returns a button that copies `text`, and confirms the copy.
pub fn copy_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    name: &'static str,
) -> impl IntoElement {
    let text = text.into();
    let label = format!("Copy {name}");
    // After a click, the component ignores clicks for two seconds. A button at the same
    // place with another text must not share the state.
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    div().id(("copy", hasher.finish())).flex_none().child(
        Clipboard::new(id)
            .small()
            .value(text)
            .tooltip(label.clone())
            .accessibility_label(label)
            .on_copied(move |_, window, cx| confirm_copy(name, window, cx)),
    )
}

/// Copies a text, and confirms the copy.
pub fn copy(text: impl Into<String>, name: &str, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    confirm_copy(name, window, cx);
}

fn confirm_copy(name: &str, window: &mut Window, cx: &mut App) {
    struct Copied;
    let message = format!("Copied {name}").into();
    window.push_notification(
        notification(None, Some(message))
            .id::<Copied>()
            .with_type(NotificationType::Success),
        cx,
    );
}
