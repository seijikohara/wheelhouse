//! Messages about finished operations.

use std::{rc::Rc, time::Duration};

use gpui_kit::{
    App, IntoElement as _, ParentElement as _, Rems, SharedString, Styled as _, Window,
    component::{
        Sizable as _, StyledExt as _, WindowExt as _,
        button::Button,
        notification::{Notification, NotificationType},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    rems, text,
};

/// The height of a line, as in the notifications of GPUI Kit.
const LINE_HEIGHT: Rems = rems(1.25);

/// The identity of the messages. A new message replaces the previous one.
struct OperationNotice;

/// The time for which the button for the way back stays.
const OFFER_TIME: Duration = Duration::from_secs(20);

/// Creates a message whose texts VoiceOver reads.
///
/// The title and the message of the `Notification` are strings without a node.
pub fn notification(title: Option<SharedString>, message: Option<SharedString>) -> Notification {
    Notification::new().content(move |_, _, _| {
        let line = || div().text_sm().line_height(LINE_HEIGHT);
        v_flex()
            .when_some(title.clone(), |this, title| {
                this.child(line().font_semibold().child(text!(title)))
            })
            .when_some(message.clone(), |this, message| {
                this.child(line().child(text!(message)))
            })
            .into_any_element()
    })
}

/// Informs the user about a finished operation.
pub fn inform(title: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let notice = notification(None, Some(title.into()))
        .id::<OperationNotice>()
        .with_type(NotificationType::Success);
    window.push_notification(notice, cx);
}

/// Explains why the app does not start an operation.
pub fn refuse(reason: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let notice = notification(None, Some(reason.into()))
        .id::<OperationNotice>()
        .with_type(NotificationType::Info);
    window.push_notification(notice, cx);
}

/// Informs the user about a finished operation that has an opposite one.
pub fn offer_undo(
    title: impl Into<SharedString>,
    undo: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    offer(title, ("undo", "Undo"), undo, window, cx);
}

/// Informs the user about a finished deletion.
pub fn offer_new_creation(
    title: impl Into<SharedString>,
    create: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    offer(title, ("create-again", "Create again…"), create, window, cx);
}

/// Informs the user about a finished operation, and shows a button with its identity and
/// its text.
fn offer(
    title: impl Into<SharedString>,
    (id, label): (&'static str, &'static str),
    act: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let act = Rc::new(act);
    let notice = notification(None, Some(title.into()))
        .id::<OperationNotice>()
        .with_type(NotificationType::Success)
        .action(move |_, _, cx| {
            let act = act.clone();
            Button::new(id)
                .outline()
                .small()
                .label(label)
                .on_click(cx.listener(move |notice, _, window, cx| {
                    notice.dismiss(window, cx);
                    let act = act.clone();
                    window.defer(cx, move |window, cx| act(window, cx));
                }))
        })
        .timeout(Some(OFFER_TIME));
    window.push_notification(notice, cx);
}

/// Informs the user about a failure. The message stays until the user closes it.
pub fn warn(
    title: impl Into<SharedString>,
    reason: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let notice = notification(Some(title.into()), Some(reason.into()))
        .id::<OperationNotice>()
        .with_type(NotificationType::Error)
        .autohide(false);
    window.push_notification(notice, cx);
}
