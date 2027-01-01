//! The events of an object.

use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _,
    component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex},
    div,
    prelude::FluentBuilder as _,
    relative,
};
use jiff::Timestamp;
use wheelhouse_core::Event;

use crate::{
    assets::IconName,
    format,
    theme::BODY,
    ui::elements::{caption, prose},
};

/// Shows the events. The newest one is the first.
pub fn render(events: &[Event], cx: &App) -> AnyElement {
    let now = Timestamp::now();
    let theme = cx.theme();
    v_flex()
        .px_4()
        .py_2()
        .children(events.iter().enumerate().map(|(index, event)| {
            let time = event.last_at.map(|time| format::ago(time, now));
            let count = (event.count > 1).then(|| {
                let first = event.first_at.map(|time| format::ago(time, now));
                match first {
                    Some(first) => format!("{} times since {first}", event.count),
                    None => format!("{} times", event.count),
                }
            });
            // VoiceOver reads the meaning of the icon with the reason.
            let reason = div()
                .id("reason")
                .role(Role::Label)
                .aria_value(event.reason.clone())
                .when(event.is_warning, |this| this.aria_description("Warning"))
                .flex_1()
                .min_w_0()
                .font_medium()
                .child(event.reason.clone());
            h_flex()
                .id(("event", index))
                .items_start()
                .gap_2()
                .py_2p5()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_none()
                        .w_4()
                        .pt_0p5()
                        .when(event.is_warning, |this| {
                            this.child(
                                Icon::new(IconName::TriangleAlert)
                                    .small()
                                    .text_color(theme.yellow),
                            )
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .text_size(BODY)
                        .line_height(relative(1.45))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(reason)
                                .children(time.map(|time| caption(time, cx))),
                        )
                        .child(prose(&event.message, cx))
                        .child(caption(
                            [Some(event.source.clone()), count]
                                .into_iter()
                                .flatten()
                                .filter(|text| !text.is_empty())
                                .collect::<Vec<_>>()
                                .join(", "),
                            cx,
                        )),
                )
        }))
        .into_any_element()
}
