//! Reads the YAML of new or changed objects.

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogFooter, DialogId},
        h_flex,
        input::{Editor, EditorState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::{Error, Object};

use super::{
    leave,
    review::{self, Question},
};
use crate::{
    assets::IconName,
    model::{
        ClusterModel,
        secret::{has_hidden_values, readable_yaml, restore_values},
    },
    theme::CAPTION,
    ui::elements::{banner, paragraph, plain},
};

const WIDTH: f32 = 720.;
const HEIGHT: f32 = 340.;

/// The dialog for new YAML.
pub struct ManifestDialog {
    model: Entity<ClusterModel>,
    editor: Entity<EditorState>,
    /// The text of the latest file. The user can read it again at any time.
    file: SharedString,
    /// The deleted objects that the text creates again. The text hides their values.
    originals: Vec<Object>,
    problem: Option<String>,
    dialog: Option<DialogId>,
}

/// Asks for a manifest, and then shows its changes.
pub fn open(
    model: &Entity<ClusterModel>,
    window: &mut Window,
    cx: &mut App,
) -> WeakEntity<ManifestDialog> {
    show(model, String::new(), Vec::new(), window, cx)
}

/// Shows the definitions of deleted objects, so the user can create them again.
///
/// # Errors
///
/// Returns an error if an object has no type.
pub fn open_again(
    model: &Entity<ClusterModel>,
    deleted: &[Object],
    window: &mut Window,
    cx: &mut App,
) -> Result<WeakEntity<ManifestDialog>, Error> {
    let objects = deleted.iter().map(Object::definition);
    let objects: Vec<Object> = objects.collect::<Result<_, _>>()?;
    let texts: Vec<String> = objects.iter().map(readable_yaml).collect();
    Ok(show(model, texts.join("---\n"), objects, window, cx))
}

fn show(
    model: &Entity<ClusterModel>,
    text: String,
    originals: Vec<Object>,
    window: &mut Window,
    cx: &mut App,
) -> WeakEntity<ManifestDialog> {
    let editor = cx.new(|cx| {
        EditorState::new(window, cx)
            .language("yaml")
            .line_number(true)
            .default_value(text)
    });
    let view = cx.new(|cx| {
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        ManifestDialog {
            model: model.clone(),
            editor: editor.clone(),
            file: SharedString::default(),
            originals,
            problem: None,
            dialog: None,
        }
    });
    let content = view.clone();
    let dialog = window.open_dialog(cx, move |dialog, _, cx| {
        let view = &content;
        let (on_click, on_cancel, on_leave) = (view.clone(), view.clone(), view.clone());
        let is_empty = view.read(cx).editor.read(cx).value().trim().is_empty();
        dialog
            .title("Apply YAML")
            .w(px(WIDTH))
            .child(view.clone())
            // The library calls this for the Return key while the dialog itself has the
            // focus. The default closes the dialog, and the user would lose the YAML.
            .on_ok(|_, _, _| false)
            // The library calls this for the Escape key and for a click beside the dialog.
            .on_cancel(move |_, window, cx| {
                let has_changes = on_leave.read(cx).has_changes(cx);
                if has_changes {
                    ManifestDialog::cancel(&on_leave, window, cx);
                }
                !has_changes
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-manifest")
                            .outline()
                            .label("Cancel")
                            .on_click(move |_, window, cx| {
                                ManifestDialog::cancel(&on_cancel, window, cx);
                            }),
                    )
                    .child(
                        Button::new("review-manifest")
                            .primary()
                            .label("Review changes…")
                            .disabled(is_empty)
                            .on_click(move |_, window, cx| {
                                ManifestDialog::review(&on_click, window, cx);
                            }),
                    ),
            )
    });
    view.update(cx, |this, _| this.dialog = Some(dialog));
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        editor.update(cx, |editor, cx| editor.focus(window, cx));
    });
    view.downgrade()
}

/// Returns an object with the values that the text hides.
fn with_values(object: Object, originals: &[Object]) -> Object {
    let original = originals
        .iter()
        .find(|original| original.kind() == object.kind() && original.key() == object.key());
    original.map_or_else(
        || object.clone(),
        |original| restore_values(&object, original),
    )
}

impl ManifestDialog {
    /// Returns whether the user would lose text.
    fn has_changes(&self, cx: &App) -> bool {
        let text = self.editor.read(cx).value();
        !text.trim().is_empty() && text != self.file
    }

    /// Describes the text that ends with the app.
    pub fn unfinished_work(&self, cx: &App) -> Option<String> {
        let is_open = self.dialog.is_some();
        (is_open && self.has_changes(cx))
            .then(|| leave::lost_yaml(&self.model.read(cx).context().name))
    }

    #[cfg(test)]
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    fn close(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if let Some(dialog) = this.update(cx, |this, _| this.dialog.take()) {
            window.close_dialog_by_id(dialog, cx);
        }
    }

    /// Closes the dialog. Asks first if the user would lose text.
    fn cancel(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if !this.read(cx).has_changes(cx) {
            Self::close(this, window, cx);
            return;
        }
        let this = this.clone();
        leave::Question::yaml().ask(move |window, cx| Self::close(&this, window, cx), window, cx);
    }

    fn review(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let (model, text) = {
            let this = this.read(cx);
            (this.model.clone(), this.editor.read(cx).value())
        };
        let objects = Object::parse_manifest(&text).map(|objects| {
            let originals = &this.read(cx).originals;
            objects
                .into_iter()
                .map(|object| with_values(object, originals))
                .collect::<Vec<_>>()
        });
        let hidden = |objects: &[Object]| {
            let object = objects.iter().find(|object| has_hidden_values(object));
            object.map(|object| object.name().to_owned())
        };
        let problem = match objects {
            Ok(objects) if let Some(name) = hidden(&objects) => format!(
                "The Secret {name:?} contains a hidden value that Wheelhouse does not know. Enter \
                 the value, or use the original name, namespace, and key."
            ),
            Ok(objects) if objects.is_empty() => "The text describes no object.".to_owned(),
            Ok(objects) => {
                let question = Question::Apply {
                    objects,
                    is_forced: false,
                    replaces_deleted: !this.read(cx).originals.is_empty(),
                };
                // The text stays under the review until the cluster accepted it.
                let this = this.clone();
                let on_done = move |window: &mut Window, cx: &mut App| {
                    Self::close(&this, window, cx);
                };
                review::ask_then(&model, question, on_done, window, cx);
                return;
            }
            Err(error) => plain(&error),
        };
        this.update(cx, |this, cx| {
            this.problem = Some(problem);
            cx.notify();
        });
    }

    /// Reads a file into the editor. Asks first if the user would lose text.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_changes(cx) {
            self.choose_file(window, cx);
            return;
        }
        let this = cx.weak_entity();
        leave::Question::replaced_yaml().ask(
            move |window, cx| {
                // The dialog can be closed.
                let _ = this.update(cx, |this, cx| this.choose_file(window, cx));
            },
            window,
            cx,
        );
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let work = cx.background_spawn(async move { std::fs::read_to_string(path) });
            let result = work.await;
            // The dialog can be closed.
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(text) => {
                        this.problem = None;
                        this.file = text.clone().into();
                        this.editor
                            .update(cx, |editor, cx| editor.set_value(text, window, cx));
                    }
                    Err(error) => {
                        this.problem = Some(format!("The file is not readable: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ManifestDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem.clone().map(|problem| {
            div()
                .id("manifest-problem")
                .test_support()
                .role(Role::Note)
                .aria_label(problem.clone())
                .child(banner(IconName::OctagonAlert, cx.theme().red, problem, cx))
        });
        v_flex()
            .gap_3()
            .child(paragraph(
                "The next step shows the differences. Nothing changes before you confirm them.",
            ))
            .child(
                div()
                    .h(px(HEIGHT))
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .overflow_hidden()
                    .text_size(CAPTION)
                    .child(
                        Editor::new(&self.editor)
                            .appearance(false)
                            .h_full()
                            .aria_label("The YAML of the objects"),
                    ),
            )
            .children(problem)
            .child(
                h_flex().child(
                    Button::new("choose-manifest")
                        .outline()
                        .small()
                        .label("Read a file…")
                        .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                ),
            )
    }
}
