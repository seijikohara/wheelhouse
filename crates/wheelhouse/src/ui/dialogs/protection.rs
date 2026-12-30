//! Asks for the name of a context before its protection ends.

use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window,
    component::{
        Disableable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
        input::{Input, InputState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::Context as ClusterContext;

use crate::{
    model::ClusterModel,
    settings::Settings,
    ui::{
        elements::{caption, paragraph},
        held_keys,
    },
};

const WIDTH: f32 = 460.;

/// Something that needs the name of the context.
enum Request {
    /// Allows changes for some time.
    Allow(Entity<ClusterModel>),
    /// Removes the protection from the settings. The text is the identity of the context.
    Remove(String),
}

struct ProtectionDialog {
    context: String,
    request: Request,
    name: Entity<InputState>,
    _name_events: Subscription,
}

/// Protects the cluster again, or asks before the app allows changes.
pub fn toggle(model: &Entity<ClusterModel>, window: &mut Window, cx: &mut App) {
    if !model.read(cx).has_protection(cx) {
        return;
    }
    if model.read(cx).unlocked_until().is_some() {
        model.update(cx, ClusterModel::lock);
        return;
    }
    let context = model.read(cx).context().name.clone();
    ask(context, Request::Allow(model.clone()), window, cx);
}

/// Asks before the app removes the protection of a context permanently.
pub fn remove(context: &ClusterContext, window: &mut Window, cx: &mut App) {
    ask(
        context.name.clone(),
        Request::Remove(context.id()),
        window,
        cx,
    );
}

fn ask(context: String, request: Request, window: &mut Window, cx: &mut App) {
    let title = match request {
        Request::Allow(_) => "Allow changes for 15 min?",
        Request::Remove(_) => "Remove the protection?",
    };
    let label = match request {
        Request::Allow(_) => "Allow changes",
        Request::Remove(_) => "Remove the protection",
    };
    let name = cx.new(|cx| InputState::new(window, cx));
    let view = cx.new(|cx| ProtectionDialog {
        _name_events: cx.observe(&name, |_, _, cx| cx.notify()),
        context,
        request,
        name: name.clone(),
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        let (on_key, on_click) = (view.clone(), view.clone());
        let is_confirmed = view.read(cx).is_confirmed(cx);
        dialog
            .title(title)
            .w(px(WIDTH))
            .child(held_keys::ignore_in_dialog(div()).child(view.clone()))
            // The library calls this for the Return key while no button has the focus.
            .on_ok(move |_, _, cx| on_key.update(cx, |view, cx| view.confirm(cx)))
            // The buttons have their own handlers. The wrappers of the library ignore
            // the keyboard, so Return on the first button would allow the changes.
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("keep-protection")
                            .outline()
                            .label("Keep the protection")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("allow-changes")
                            .primary()
                            .label(label)
                            .disabled(!is_confirmed)
                            .on_click(move |_, window, cx| {
                                if on_click.update(cx, |view, cx| view.confirm(cx)) {
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        name.update(cx, |name, cx| name.focus(window, cx));
    });
}

impl ProtectionDialog {
    fn is_confirmed(&self, cx: &App) -> bool {
        self.name.read(cx).value().trim() == self.context
    }

    /// Ends the protection if the name is correct. Returns whether the dialog can close.
    fn confirm(&self, cx: &mut Context<Self>) -> bool {
        let is_confirmed = self.is_confirmed(cx);
        if is_confirmed {
            match &self.request {
                Request::Allow(model) => model.update(cx, ClusterModel::unlock),
                Request::Remove(id) => Settings::update(cx, |values| {
                    values.context(id).is_protected = Some(false);
                }),
            }
        }
        is_confirmed
    }
}

impl Render for ProtectionDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = &self.context;
        let effect = match self.request {
            Request::Allow(_) => "The protection returns after 15 minutes.",
            Request::Remove(_) => {
                "Without the protection, Wheelhouse allows changes at any time, also after the \
                 next start."
            }
        };
        v_flex()
            .gap_4()
            .child(paragraph(format!(
                "Wheelhouse refuses all changes of {name}, because the context is protected. \
                 {effect}"
            )))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(caption(format!("Type {name} to confirm"), cx))
                    .child(Input::new(&self.name).aria_label("The name of the context")),
            )
    }
}
