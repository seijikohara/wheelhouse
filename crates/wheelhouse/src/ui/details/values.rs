//! The values of a config map or a secret.

use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex},
    div, relative,
};
use wheelhouse_core::{Action, Content, Object};

use super::{DetailsPanel, overview::section};
use crate::{
    assets::IconName,
    format,
    model::proposal::Proposals,
    theme::{BODY, CAPTION},
    ui::{
        dialogs::review::{self, Question},
        elements::{caption, code, copy, icon_button, quiet_icon},
    },
};

/// The number of lines of a value in the overview.
const LINES: usize = 6;

impl DetailsPanel {
    /// Shows each value with its commands. The values of a secret stay hidden.
    pub(super) fn render_values(
        &self,
        object: &Object,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_secret = object.kind() == "Secret";
        if !is_secret && object.kind() != "ConfigMap" {
            return None;
        }
        let action = Action::new("patch", self.object.resource.clone());
        let obstacle = self
            .model
            .read(cx)
            .obstacle(&action, object.namespace(), cx);
        let rows: Vec<AnyElement> = object
            .values()
            .into_iter()
            .enumerate()
            .map(|(index, (key, value))| {
                self.render_value(index, key, &value, is_secret, obstacle.is_none(), cx)
            })
            .collect();
        let content = if rows.is_empty() {
            caption("The object has no values.", cx).into_any_element()
        } else {
            v_flex().gap_3().children(rows).into_any_element()
        };
        Some(section("Values", content).into_any_element())
    }

    fn render_value(
        &self,
        index: usize,
        key: &str,
        value: &Content,
        is_secret: bool,
        can_change: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_shown = !is_secret || self.shown_value.as_deref() == Some(key);
        let size = format::bytes(value.as_bytes().len() as u64);
        let text: SharedString = match value.as_text() {
            None => format!("{size} that are not a text").into(),
            Some(text) if is_shown => text.trim_end().to_owned().into(),
            Some(_) => format!("Hidden, {size}").into(),
        };
        let copied = value.as_text().map(str::to_owned);
        let reveal = is_secret.then(|| {
            let shown = key.to_owned();
            let (hover, active) = (cx.theme().list_hover, cx.theme().muted);
            div()
                .id(("show-value", index))
                .test_support()
                .role(Role::Button)
                .aria_label(format!("Press and hold to show {key}"))
                .flex()
                .items_center()
                .justify_center()
                .size_6()
                .rounded(cx.theme().radius)
                .hover(|this| this.bg(hover))
                .active(|this| this.bg(active))
                .child(quiet_icon(IconName::Eye, cx))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.shown_value = Some(shown.clone());
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.hide(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.hide(cx)),
                )
        });
        let copy_button = copied.clone().map(|text| {
            icon_button(("copy-value", index), IconName::Copy, "Copy the value")
                .on_click(move |_, window, cx| copy(text.clone(), "the value", window, cx))
        });
        let known = (
            key.to_owned(),
            if is_secret {
                String::new()
            } else {
                copied.unwrap_or_default()
            },
        );
        let removed = key.to_owned();
        let changes = can_change.then(|| {
            h_flex()
                .gap_0p5()
                .child(
                    icon_button(("edit-value", index), IconName::Pencil, "Change the value…")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_value(known.clone(), window, cx);
                        })),
                )
                .child(
                    icon_button(
                        ("remove-value", index),
                        IconName::Trash,
                        "Remove the value…",
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.remove_value(&removed, window, cx);
                    })),
                )
        });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        code(key.to_owned(), cx)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(BODY)
                            .font_medium(),
                    )
                    .children(reveal)
                    .children(copy_button)
                    .children(changes),
            )
            .child(
                code(text, cx)
                    .px_3()
                    .py_2()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .text_size(CAPTION)
                    .line_height(relative(1.5))
                    .line_clamp(LINES),
            )
            .into_any_element()
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.shown_value = None;
        cx.notify();
    }

    fn edit_value(&self, known: (String, String), window: &mut Window, cx: &mut Context<Self>) {
        let question = Question::key(self.object.clone(), Some(known), window, cx);
        review::ask(&self.model, question, window, cx);
    }

    fn remove_value(&self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let proposal = Proposals::new(self.model.read(cx)).remove_key(&self.object, key);
        review::open(&self.model, proposal, window, cx);
    }
}
