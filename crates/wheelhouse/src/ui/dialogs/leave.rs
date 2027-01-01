//! Asks before the app discards something that the user would lose.

use std::{iter, rc::Rc};

use gpui_kit::{
    App, InteractiveElement as _, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{
        WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogFooter, DialogId},
        v_flex,
    },
    px,
};

use crate::{
    model::proposal::HelmChange,
    ui::{elements::group_paragraph, held_keys},
};

const WIDTH: f32 = 440.;

/// Something that happens after an answer.
type Answer = Rc<dyn Fn(&mut Window, &mut App)>;

/// Explains that changed YAML of a cluster ends with the app.
pub fn lost_yaml(cluster: &str) -> String {
    format!("The cluster {cluster} does not have the changed YAML yet. You cannot restore it.")
}

/// A question before the app discards something.
pub struct Question {
    title: SharedString,
    /// The explanation, with one paragraph for each reason.
    reasons: Vec<SharedString>,
    /// The label of the button that keeps everything.
    stay: &'static str,
    /// The label of the button that discards.
    leave: &'static str,
    on_stay: Answer,
}

impl Question {
    /// Asks about YAML that the user changed.
    pub fn yaml() -> Self {
        Self {
            title: "Discard the changed YAML?".into(),
            reasons: vec![
                "The cluster does not have your changes yet. You cannot restore them.".into(),
            ],
            stay: "Keep editing",
            leave: "Discard",
            on_stay: Rc::new(|_, _| {}),
        }
    }

    /// Asks about a file that replaces YAML of the user.
    pub fn replaced_yaml() -> Self {
        Self {
            title: "Replace the YAML with a file?".into(),
            leave: "Replace",
            ..Self::yaml()
        }
    }

    /// Asks before the end of the app.
    pub fn quit(reasons: Vec<String>) -> Self {
        Self {
            title: "Quit Wheelhouse?".into(),
            reasons: reasons.into_iter().map(SharedString::from).collect(),
            stay: "Cancel",
            leave: "Quit",
            on_stay: Rc::new(|_, _| {}),
        }
    }

    /// Shows that the app waits for changes by Helm before it quits. `changes` contains the
    /// names of the clusters.
    pub fn wait_for_helm(changes: &[(String, HelmChange)]) -> Self {
        let changes = changes.iter().map(|(cluster, change)| {
            format!(
                "Helm still {} the release {} of {cluster}. {}",
                change.activity(),
                change.release,
                change.result_of_stop()
            )
        });
        let wait = "Wheelhouse waits for Helm, and then quits. It stays open if the change fails.";
        Self {
            title: "Wheelhouse waits for Helm".into(),
            leave: "Stop Helm and quit",
            ..Self::quit(iter::once(wait.to_owned()).chain(changes).collect())
        }
    }

    /// Asks before the end of a change that cannot store its state.
    pub fn stop(change: &HelmChange) -> Self {
        Self {
            title: "Stop Helm in the middle of the change?".into(),
            reasons: vec![change.result_of_stop().into()],
            stay: "Keep waiting",
            leave: "Stop Helm",
            on_stay: Rc::new(|_, _| {}),
        }
    }

    /// Calls `on_stay` if the user keeps everything.
    pub fn on_stay(mut self, on_stay: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_stay = Rc::new(on_stay);
        self
    }

    /// Shows the question. Only the button that discards calls `on_leave`. The result closes
    /// a question that has no meaning any more.
    pub fn ask(
        self,
        on_leave: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> DialogId {
        let Self {
            title,
            reasons,
            stay,
            leave,
            on_stay,
        } = self;
        let on_leave: Answer = Rc::new(on_leave);
        let first = cx.focus_handle();
        let focus = first.clone();
        let dialog = window.open_dialog(cx, move |dialog, _, _| {
            let (on_cancel, on_stay, on_leave) =
                (on_stay.clone(), on_stay.clone(), on_leave.clone());
            dialog
                .title(title.clone())
                .w(px(WIDTH))
                .child(
                    v_flex()
                        .id("leave-reason")
                        .test_support()
                        .role(Role::Group)
                        .aria_label(reasons.join(" "))
                        .gap_2()
                        .children(reasons.iter().cloned().map(group_paragraph)),
                )
                // The library calls this for the Return key while no button has the focus.
                .on_ok(|_, _, _| false)
                // The library calls this for the Escape key and for a click beside the dialog.
                .on_cancel(move |_, window, cx| {
                    on_cancel(window, cx);
                    true
                })
                // The buttons have their own handlers. The wrappers of the library ignore
                // the keyboard, so Return on the first button would discard.
                .footer(
                    DialogFooter::new()
                        .child(
                            held_keys::ignore_in_button(Button::new("stay"))
                                .outline()
                                .label(stay)
                                .track_focus(&first)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    on_stay(window, cx);
                                }),
                        )
                        .child(
                            held_keys::ignore_in_button(Button::new("leave"))
                                .danger()
                                .label(leave)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    on_leave(window, cx);
                                }),
                        ),
                )
        });
        // The dialog takes the focus when it appears for the first time.
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        dialog
    }
}
