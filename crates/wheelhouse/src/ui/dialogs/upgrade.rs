//! Asks for the chart and the values of a new revision of a Helm release.

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Role, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogFooter, DialogId},
        h_flex,
        input::{Editor, EditorState, Input, InputState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::{ChartLocation, Control, Error, Release, ReleaseContent, ReleaseUpgrade};

use super::{
    leave,
    review::{self, Question},
};
use crate::{
    assets::IconName,
    model::{
        ClusterModel,
        proposal::{Proposal, Proposals},
    },
    settings::Settings,
    theme::CAPTION,
    ui::{
        elements::{banner, caption, paragraph, plain},
        held_keys,
    },
};

const WIDTH: f32 = 720.;
/// The height of the values in pixels.
const HEIGHT: f32 = 240.;
const LOCATION: &str = "Location of the chart";
const VERSION: &str = "Version of the chart";

/// The dialog for a new revision.
pub struct UpgradeDialog {
    model: Entity<ClusterModel>,
    release: Release,
    location: Entity<InputState>,
    version: Entity<InputState>,
    values: Entity<EditorState>,
    /// The values of the present revision.
    present_values: String,
    problem: Option<String>,
    /// Ends the work of Helm. `None` means that Helm does not work.
    checking: Option<Control>,
    dialog: Option<DialogId>,
}

/// Returns the name of a release in the settings of its context. Both stores can contain a
/// release with the same name.
fn settings_key(release: &Release) -> String {
    let Release {
        namespace, name, ..
    } = release;
    format!("{}/{namespace}/{name}", release.store.driver())
}

/// Asks for the chart and the values, and then shows the changes.
pub fn open(
    model: &Entity<ClusterModel>,
    content: &ReleaseContent,
    window: &mut Window,
    cx: &mut App,
) -> WeakEntity<UpgradeDialog> {
    let release = content.release.clone();
    let title = format!("Upgrade {}", release.name);
    let contexts = &Settings::get(cx).contexts;
    let known = contexts
        .get(model.read(cx).id())
        .and_then(|context| context.charts.get(&settings_key(&release)))
        .cloned();
    let location = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://charts.example.com")
            .default_value(known.unwrap_or_default())
    });
    let version = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("The newest version")
            .default_value(release.chart_version.clone())
    });
    let values = cx.new(|cx| {
        EditorState::new(window, cx)
            .language("yaml")
            .line_number(true)
            .default_value(content.values.clone())
    });
    let first = location.clone();
    let view = cx.new(|cx| {
        cx.observe(&location, |_, _, cx| cx.notify()).detach();
        UpgradeDialog {
            model: model.clone(),
            release,
            location,
            version,
            values,
            present_values: content.values.clone(),
            problem: None,
            checking: None,
            dialog: None,
        }
    });
    let content = view.clone();
    let dialog = window.open_dialog(cx, move |dialog, _, cx| {
        let view = &content;
        let (on_key, on_click) = (view.clone(), view.clone());
        let (on_cancel, on_leave) = (view.clone(), view.clone());
        let this = view.read(cx);
        let is_checking = this.checking.is_some();
        let is_empty = this.location.read(cx).value().trim().is_empty();
        dialog
            .title(title.clone())
            .w(px(WIDTH))
            .close_button(!is_checking)
            .child(held_keys::ignore_in_dialog(div()).child(view.clone()))
            // The library calls this for the Return key while no button has the focus.
            .on_ok(move |_, window, cx| {
                if !is_empty {
                    UpgradeDialog::review(&on_key, window, cx);
                }
                false
            })
            // The library calls this for the Escape key and for a click beside the dialog.
            .on_cancel(move |_, window, cx| {
                let this = on_leave.read(cx);
                let can_close = this.checking.is_none() && !this.has_changes(cx);
                if !can_close {
                    UpgradeDialog::cancel(&on_leave, window, cx);
                }
                can_close
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-upgrade")
                            .outline()
                            .label(if is_checking { "Stop" } else { "Cancel" })
                            .on_click(move |_, window, cx| {
                                UpgradeDialog::cancel(&on_cancel, window, cx);
                            }),
                    )
                    .child(
                        Button::new("review-upgrade")
                            .primary()
                            .label("Review changes…")
                            .disabled(is_empty)
                            .loading(is_checking)
                            .on_click(move |_, window, cx| {
                                UpgradeDialog::review(&on_click, window, cx);
                            }),
                    ),
            )
    });
    view.update(cx, |this, _| this.dialog = Some(dialog));
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        first.update(cx, |first, cx| first.focus(window, cx));
    });
    view.downgrade()
}

impl UpgradeDialog {
    /// Returns whether the user would lose values.
    fn has_changes(&self, cx: &App) -> bool {
        self.values.read(cx).value() != self.present_values
    }

    /// Describes the values that end with the app.
    pub fn unfinished_work(&self, cx: &App) -> Option<String> {
        let is_open = self.dialog.is_some();
        (is_open && self.has_changes(cx))
            .then(|| leave::lost_yaml(&self.model.read(cx).context().name))
    }

    fn close(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if let Some(dialog) = this.update(cx, |this, _| this.dialog.take()) {
            window.close_dialog_by_id(dialog, cx);
        }
    }

    /// Stops the work of Helm, or closes the dialog. Asks first if the user would lose
    /// values.
    fn cancel(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if let Some(control) = &this.read(cx).checking {
            control.cancel();
            return;
        }
        if !this.read(cx).has_changes(cx) {
            Self::close(this, window, cx);
            return;
        }
        let this = this.clone();
        leave::Question::yaml().ask(move |window, cx| Self::close(&this, window, cx), window, cx);
    }

    fn fail(&mut self, problem: String, cx: &mut Context<Self>) {
        self.problem = Some(problem);
        cx.notify();
    }

    /// Returns whether the location is a folder, which contains only one version.
    fn has_folder(&self, cx: &App) -> bool {
        let location = self.location.read(cx).value().parse();
        matches!(location, Ok(ChartLocation::Folder(_)))
    }

    fn upgrade(&self, cx: &App) -> Result<ReleaseUpgrade, Error> {
        let version = self.version.read(cx).value();
        let version = version.trim();
        Ok(ReleaseUpgrade {
            release: self.release.clone(),
            location: self.location.read(cx).value().parse()?,
            version: (!version.is_empty()).then(|| version.to_owned()),
            values: self.values.read(cx).value().to_string(),
        })
    }

    /// Asks Helm for the next revision, and shows its differences.
    fn review(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        if this.read(cx).checking.is_some() {
            return;
        }
        let model = this.read(cx).model.clone();
        let upgrade = match this.read(cx).upgrade(cx) {
            Ok(upgrade) => upgrade,
            Err(error) => {
                this.update(cx, |this, cx| this.fail(plain(&error), cx));
                return;
            }
        };
        // The review needs the same permission as the change.
        let Some(api) = model.update(cx, ClusterModel::api_for_change) else {
            let name = model.read(cx).context().name.clone();
            let problem = format!("{name} is not connected. Connect again first.");
            this.update(cx, |this, cx| this.fail(problem, cx));
            return;
        };
        let control = Control::default();
        this.update(cx, |this, cx| {
            this.problem = None;
            this.checking = Some(control.clone());
            cx.notify();
        });
        let location = upgrade.location.to_string();
        let work = cx.background_spawn(async move { api.preview_upgrade(&upgrade, &control) });
        let this = this.clone();
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                // The window can be closed.
                let _ = cx.update(|window, cx| {
                    this.update(cx, |this, cx| {
                        this.checking = None;
                        cx.notify();
                    });
                    let proposal = result.and_then(|reviewed| {
                        Proposals::new(model.read(cx)).upgrade_release(&reviewed)
                    });
                    match proposal {
                        Ok(proposal) => Self::confirm(&this, proposal, location, window, cx),
                        Err(Error::Canceled) => {}
                        Err(error) => {
                            this.update(cx, |this, cx| this.fail(plain(&error), cx));
                        }
                    }
                });
            })
            .detach();
    }

    /// Remembers the location, because Helm found the chart in it, and shows the changes.
    fn confirm(
        this: &Entity<Self>,
        proposal: Proposal,
        location: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let model = this.read(cx).model.clone();
        let key = settings_key(&this.read(cx).release);
        let id = model.read(cx).id().to_owned();
        Settings::update(cx, |values| {
            values.context(&id).charts.insert(key, location);
        });
        // The values stay under the review until Helm installed them.
        let this = this.clone();
        let on_done = move |window: &mut Window, cx: &mut App| Self::close(&this, window, cx);
        let question = Question::Ready(Box::new(proposal));
        review::ask_then(&model, question, on_done, window, cx);
    }

    fn choose_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let folder = folder.display().to_string();
            // The dialog can be closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.location
                    .update(cx, |input, cx| input.set_value(folder, window, cx));
            });
        })
        .detach();
    }
}

impl Render for UpgradeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_checking = self.checking.is_some();
        let has_folder = self.has_folder(cx);
        let problem = self.problem.clone().map(|problem| {
            div()
                .id("upgrade-problem")
                .test_support()
                .role(Role::Note)
                .aria_label(problem.clone())
                .child(banner(IconName::OctagonAlert, cx.theme().red, problem, cx))
        });
        let location = h_flex()
            .gap_2()
            .child(
                Input::new(&self.location)
                    .disabled(is_checking)
                    .aria_label(LOCATION),
            )
            .child(
                Button::new("choose-chart")
                    .outline()
                    .label("Choose a folder…")
                    .disabled(is_checking)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
            );
        let version = if has_folder {
            caption("The folder contains one version of the chart.", cx).into_any_element()
        } else {
            Input::new(&self.version)
                .disabled(is_checking)
                .aria_label(VERSION)
                .into_any_element()
        };
        let values = div()
            .h(px(HEIGHT))
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .text_size(CAPTION)
            .child(
                Editor::new(&self.values)
                    .readonly(is_checking)
                    .appearance(false)
                    .h_full()
                    .aria_label("Your values"),
            );
        let field = |name: &'static str, cx: &App| v_flex().gap_1p5().child(caption(name, cx));
        v_flex()
            .gap_4()
            .child(paragraph(
                "The next step shows the differences. Nothing changes before you confirm them.",
            ))
            .child(field(LOCATION, cx).child(location).child(caption(
                "Enter the address of a chart repository, the oci:// address of the chart, \
                     or the full path of its folder. Wheelhouse remembers the location.",
                cx,
            )))
            .child(field(VERSION, cx).child(version))
            .child(field("Your values", cx).child(held_keys::long_text(values)))
            .children(problem)
            .children(is_checking.then(|| caption("Helm reads and checks the chart…", cx)))
    }
}
