//! Draws the way from an object to the cause of its problem as a chain.
//!
//! All joints are intact, except for the one before the cause.

use gpui_kit::{
    App, Div, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex},
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    model::{ClusterModel, Destination, DetailTab, chain::Link},
    theme::{BODY, CAPTION, lamp},
};

/// The width of a joint, which reaches into the links at both sides.
const JOINT: f32 = 34.;
const JOINT_HEIGHT: f32 = 12.;
/// The part of a joint that covers the border of a link.
const OVERLAP: f32 = 8.;
/// The widest link.
const LINK_WIDTH: f32 = 260.;

/// Shows the chain. `row` tells the chains of a page apart. A click on a link opens the
/// object.
pub fn broken_chain(
    row: usize,
    links: Vec<Link>,
    is_resolved: bool,
    model: &Entity<ClusterModel>,
    cx: &App,
) -> impl IntoElement {
    let last = links.len().saturating_sub(1);
    let description = links
        .iter()
        .map(|link| format!("{} {}", link.kind, link.name))
        .collect::<Vec<_>>()
        .join(", ");
    h_flex()
        .id(("chain", row))
        .role(Role::Group)
        .aria_label(format!("The way to the cause: {description}"))
        .flex_wrap()
        .gap_y_2()
        .children(links.into_iter().enumerate().map(|(index, link)| {
            let is_broken = index == last && !is_resolved;
            h_flex()
                .min_w_0()
                .when(index > 0, |this| {
                    this.child(if is_broken {
                        broken_joint(cx)
                    } else {
                        joint(cx)
                    })
                })
                .child(render_link(row, index, link, is_broken, model, cx))
        }))
}

fn render_link(
    row: usize,
    index: usize,
    link: Link,
    is_broken: bool,
    model: &Entity<ClusterModel>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let (hover, active) = (theme.list_hover, theme.muted);
    let object = link
        .object
        .as_ref()
        .and_then(|object| model.read(cx).resolve(object));
    let border = if is_broken { lamp(cx) } else { theme.border };
    let label = format!("Open {} {}", link.kind, link.name);
    // GPUI Kit has no card. An object that the app cannot open is not a button.
    v_flex()
        .id(format!("chain-{row}-{index}"))
        .test_support()
        .min_w_0()
        .max_w(px(LINK_WIDTH))
        .px_3()
        .py_1()
        .rounded(theme.radius)
        .border_1()
        .border_color(border)
        .child(
            div()
                .text_size(CAPTION)
                .text_color(theme.muted_foreground)
                .child(link.kind),
        )
        .child(
            div()
                .truncate()
                .text_size(BODY)
                .when(is_broken, |this| this.font_medium())
                .child(link.name),
        )
        .when_some(object, |this, object| {
            let model = model.clone();
            this.role(Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .hover(|this| this.bg(hover))
                .active(|this| this.bg(active))
                .focus_visible(|this| this.bg(hover))
                .on_click(move |_, _, cx| {
                    let place = Destination::Object(object.clone(), DetailTab::Overview);
                    model.update(cx, |model, cx| model.show(place, cx));
                })
        })
}

/// The space of a joint between two links.
fn joint_space() -> Div {
    h_flex()
        .flex_none()
        .w(px(JOINT - 2. * OVERLAP))
        .justify_center()
}

/// A closed ring that connects two links.
fn joint(cx: &App) -> Div {
    joint_space().child(
        div()
            .flex_none()
            .w(px(JOINT))
            .h(px(JOINT_HEIGHT))
            .rounded_full()
            .border_1()
            .border_color(cx.theme().muted_foreground.opacity(0.6)),
    )
}

/// The two halves of a broken ring. The second half hangs lower.
fn broken_joint(cx: &App) -> Div {
    let color = lamp(cx);
    let half = || {
        div()
            .flex_none()
            .w(px(JOINT / 2. - 4.))
            .h(px(JOINT_HEIGHT))
            .border_y_2()
            .border_color(color)
    };
    joint_space()
        .gap(px(8.))
        .child(half().border_l_2().rounded_l_full().mt(px(-4.)))
        .child(half().border_r_2().rounded_r_full().mt(px(6.)))
}
