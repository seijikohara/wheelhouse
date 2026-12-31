//! The YAML form of an object, which the user can edit.

use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Editor, EditorState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};
use wheelhouse_core::{Action, Object, ObjectRef};

use crate::{
    assets::IconName,
    model::{
        ClusterModel,
        proposal::Proposals,
        secret::{has_hidden_values, readable_yaml, restore_values},
    },
    theme::CAPTION,
    ui::{
        dialogs::{
            leave,
            review::{self, Question},
        },
        elements::{banner, caption, plain},
    },
};

pub struct YamlView {
    model: Entity<ClusterModel>,
    reference: ObjectRef,
    /// The object in the editor. It stays the same while the user edits it.
    object: Arc<Object>,
    latest: Arc<Object>,
    editor: Entity<EditorState>,
    is_editing: bool,
    /// The reason why the text is not an object.
    problem: Option<String>,
}

impl YamlView {
    pub fn new(
        model: Entity<ClusterModel>,
        reference: ObjectRef,
        object: Arc<Object>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = readable_yaml(&object);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("yaml")
                .line_number(true)
                .default_value(text)
        });
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            reference,
            latest: object.clone(),
            object,
            editor,
            is_editing: false,
            problem: None,
        }
    }

    /// Shows a new form of the object. The text of the user stays.
    pub fn show(&mut self, object: Arc<Object>, window: &mut Window, cx: &mut Context<Self>) {
        self.latest = object;
        if !self.is_editing && self.latest.resource_version() != self.object.resource_version() {
            self.reset(window, cx);
        }
    }

    /// Returns whether the user changed the text and did not apply it.
    pub fn has_changes(&self, cx: &App) -> bool {
        self.is_editing && self.editor.read(cx).value() != readable_yaml(&self.object)
    }

    /// Ends the editing. Asks first if the user changed the text.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_changes(cx) {
            self.reset(window, cx);
            return;
        }
        let view = cx.weak_entity();
        leave::Question::yaml().ask(
            move |window, cx| {
                // The object can be closed.
                let _ = view.update(cx, |view, cx| view.reset(window, cx));
            },
            window,
            cx,
        );
    }

    /// Returns to the text of the cluster.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_editing = false;
        self.problem = None;
        self.object = self.latest.clone();
        let text = readable_yaml(&self.object);
        self.editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset(window, cx);
        self.is_editing = true;
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    /// Shows the changes before the app applies them.
    fn review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value();
        self.problem = None;
        cx.notify();
        let edited = match Object::parse_manifest(&text) {
            Ok(objects) if objects.len() == 1 => restore_values(&objects[0], Some(&self.object)),
            Ok(_) => {
                self.problem = Some("The text must describe exactly one object.".to_owned());
                return;
            }
            Err(error) => {
                self.problem = Some(plain(&error));
                return;
            }
        };
        if has_hidden_values(&edited) {
            self.problem = Some(
                "The Secret contains a hidden value that Wheelhouse does not know. Enter the \
                 value, or use the original key."
                    .to_owned(),
            );
            return;
        }
        let proposal = {
            let proposals = Proposals::new(self.model.read(cx));
            proposals.edit(&self.reference, (*self.object).clone(), edited)
        };
        let view = cx.weak_entity();
        review::ask_then(
            &self.model,
            Question::Ready(Box::new(proposal)),
            move |window, cx| {
                // The user can open another object in the meantime.
                let _ = view.update(cx, |view, cx| view.reset(window, cx));
            },
            window,
            cx,
        );
    }
}

impl Render for YamlView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let action = Action::new("patch", self.reference.resource.clone());
        let namespace = self.reference.namespace();
        let obstacle = self.model.read(cx).obstacle(&action, namespace, cx);
        let is_secret = self.object.kind() == "Secret";
        let hint = match (&obstacle, is_secret, self.is_editing) {
            (Some(reason), ..) => Some(reason.clone()),
            (None, true, true) => Some("Write new values in base64.".into()),
            (None, true, false) => Some("The values are hidden.".into()),
            _ => None,
        };
        let bar = h_flex()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(hint.map(|hint| caption(hint, cx))),
            )
            .map(|this| {
                if self.is_editing {
                    this.child(
                        Button::new("cancel-edit")
                            .outline()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("review-yaml")
                            .primary()
                            .small()
                            .label("Review changes…")
                            .on_click(cx.listener(|this, _, window, cx| this.review(window, cx))),
                    )
                } else {
                    this.child(
                        Button::new("edit-yaml")
                            .outline()
                            .small()
                            .label("Edit")
                            .disabled(obstacle.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
                    )
                }
            });
        let problem = self.problem.clone().map(|problem| {
            let red = cx.theme().red;
            div()
                .id("yaml-problem")
                .test_support()
                .role(Role::Note)
                .aria_label(problem.clone())
                .px_4()
                .pb_2()
                .child(banner(IconName::OctagonAlert, red, problem, cx))
        });
        v_flex().size_full().child(bar).children(problem).child(
            div().flex_1().min_h_0().text_size(CAPTION).child(
                Editor::new(&self.editor)
                    .readonly(!self.is_editing)
                    .appearance(false)
                    .h_full()
                    .aria_label("The YAML of the object"),
            ),
        )
    }
}
