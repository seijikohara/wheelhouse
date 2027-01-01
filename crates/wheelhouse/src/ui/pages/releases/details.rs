//! The details of a Helm release.

use std::{collections::HashMap, sync::Arc};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _,
        alert::AlertVariant,
        button::{Button, ButtonVariants as _},
        collapsible::Collapsible,
        h_flex,
        input::EditorState,
        tab::{Tab, TabBar},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    relative, text,
};
use jiff::Timestamp;
use wheelhouse_core::{Control, Error, Release, ReleaseContent};

use crate::{
    assets::IconName,
    engine::Api,
    format,
    model::{
        ClusterEvent, ClusterModel, Loaded,
        proposal::{Proposal, Proposals},
        release::{documents, health, manifest, state, store_name},
    },
    theme::{BODY, TITLE, health_color},
    ui::{
        dialogs::review,
        differences::Differences,
        elements::{
            alert, caption, code_editor, disclosure, explained, fact, facts, heading, icon_button,
            paragraph, plain, reading, scroll_area, state_shape,
        },
    },
};

pub enum ReleaseEvent {
    Close,
}

/// A part of the details.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseTab {
    #[default]
    Overview,
    Values,
    Manifest,
    History,
}

const TABS: [(ReleaseTab, &str); 4] = [
    (ReleaseTab::Overview, "Overview"),
    (ReleaseTab::Values, "Values"),
    (ReleaseTab::Manifest, "Manifest"),
    (ReleaseTab::History, "History"),
];

/// The texts of a release.
struct Content {
    content: ReleaseContent,
    /// The objects without the values of secrets, or the reason why they are not
    /// readable.
    manifest: Result<(), Error>,
}

pub struct ReleaseDetails {
    model: Entity<ClusterModel>,
    release: Release,
    tab: ReleaseTab,
    content: Loaded<Arc<Content>>,
    history: Loaded<Vec<Release>>,
    /// Whether the user can change a release, because the command `helm` exists.
    has_helm: bool,
    /// Whether the values of the chart are visible instead of the values of the user.
    has_chart_values: bool,
    values: Entity<EditorState>,
    manifest: Entity<EditorState>,
    /// The changes since the open revisions, by the number of the revision.
    changes: HashMap<u32, Loaded<Differences>>,
    scroll: ScrollHandle,
}

impl EventEmitter<ReleaseEvent> for ReleaseDetails {}

impl ReleaseDetails {
    pub fn new(
        model: Entity<ClusterModel>,
        release: Release,
        tab: ReleaseTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("yaml")
                    .line_number(true)
            })
        };
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let this = Self {
            model,
            release,
            tab,
            content: Loaded::Reading,
            history: Loaded::Reading,
            has_helm: false,
            has_chart_values: false,
            values: editor(window, cx),
            manifest: editor(window, cx),
            changes: HashMap::new(),
            scroll: ScrollHandle::new(),
        };
        this.read(window, cx);
        this
    }

    pub fn release(&self) -> &Release {
        &self.release
    }

    pub fn tab(&self) -> ReleaseTab {
        self.tab
    }

    fn api(&self, cx: &App) -> Option<Arc<dyn Api>> {
        self.model.read(cx).api()
    }

    fn read(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(api) = self.api(cx) else {
            return;
        };
        let release = self.release.clone();
        let content = cx.background_spawn({
            let (api, release) = (api.clone(), release.clone());
            async move {
                let content = api.release_content(&release, &Control::default())?;
                let text = manifest(&content);
                Ok::<_, Error>((content, text))
            }
        });
        let history = cx.background_spawn(async move {
            let history = api.release_history(&release, &Control::default());
            (history, api.has_helm())
        });
        cx.spawn_in(window, async move |this, cx| {
            let (history, has_helm) = history.await;
            let content = content.await;
            // The user can select another release.
            let _ = this.update_in(cx, |this, window, cx| {
                this.has_helm = has_helm;
                this.history = match history {
                    Ok(mut history) => {
                        history.sort_by_key(|release| std::cmp::Reverse(release.revision));
                        Loaded::Ready(history)
                    }
                    Err(error) => Loaded::Failed(error),
                };
                this.content = match content {
                    Ok((content, text)) => {
                        let manifest = text.map(|text| {
                            this.manifest
                                .update(cx, |editor, cx| editor.set_value(text, window, cx));
                        });
                        Loaded::Ready(Arc::new(Content { content, manifest }))
                    }
                    Err(error) => Loaded::Failed(error),
                };
                this.show_values(false, window, cx);
            });
        })
        .detach();
    }

    /// Shows the values of the chart, or the values that the user gave.
    fn show_values(&mut self, of_chart: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.has_chart_values = of_chart;
        if let Loaded::Ready(content) = &self.content {
            let content = &content.content;
            let text = if of_chart {
                content.chart_values.clone()
            } else {
                content.values.clone()
            };
            self.values
                .update(cx, |editor, cx| editor.set_value(text, window, cx));
        }
        cx.notify();
    }

    /// Shows or hides the changes since an earlier revision.
    fn toggle_changes(&mut self, earlier: &Release, cx: &mut Context<Self>) {
        let revision = earlier.revision;
        cx.notify();
        if self.changes.remove(&revision).is_some() {
            return;
        }
        let (Some(api), Loaded::Ready(present)) = (self.api(cx), &self.content) else {
            return;
        };
        self.changes.insert(revision, Loaded::Reading);
        let (earlier, present) = (earlier.clone(), present.clone());
        let work = cx.background_spawn(async move {
            let earlier = api.release_content(&earlier, &Control::default())?;
            documents(&earlier, &present.content)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // The user can select another release.
            let _ = this.update(cx, |this, cx| {
                let differences = match result {
                    Ok(documents) => Loaded::Ready(Differences::new(&documents, cx)),
                    Err(error) => Loaded::Failed(error),
                };
                // The user can hide the changes in the meantime.
                if let Some(changes) = this.changes.get_mut(&revision) {
                    *changes = differences;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Returns the problem of the release or of one of its revisions. Helm reads all
    /// revisions for each change, so a wrong one can lead to the objects of another
    /// release.
    fn problem(&self) -> Option<&str> {
        let history = match &self.history {
            Loaded::Ready(history) => history.as_slice(),
            Loaded::Reading | Loaded::Failed(_) => &[],
        };
        let mut releases = [&self.release].into_iter().chain(history);
        releases.find_map(|release| release.problem.as_deref())
    }

    /// Returns the reason why the user cannot change the release.
    fn obstacle(&self, cx: &App) -> Option<SharedString> {
        if let Some(problem) = self.problem() {
            return Some(problem.to_owned().into());
        }
        let model = self.model.read(cx);
        if model.is_protected(cx) {
            return Some(model.protection_notice());
        }
        (!self.has_helm).then(|| "Install helm to change a release.".into())
    }

    fn ask(
        &self,
        proposal: impl FnOnce(&Proposals<'_>) -> Proposal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let proposal = proposal(&Proposals::new(self.model.read(cx)));
        review::open(&self.model, proposal, window, cx);
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let release = &self.release;
        let health = health(release);
        let obstacle = self.obstacle(cx);
        let content = match &self.content {
            Loaded::Ready(content) => Some(content.clone()),
            Loaded::Reading | Loaded::Failed(_) => None,
        };
        let no_values = content.is_none().then_some("The values are not readable.");
        let upgrade_obstacle = obstacle.clone().or(no_values.map(SharedString::from));
        let place = format!("Helm release in {}", release.namespace);
        let problem = self.problem().map(|problem| {
            let text = format!("Wheelhouse does not change this release. {problem}.");
            let id = "release-problem";
            alert(id, IconName::TriangleAlert, AlertVariant::Warning, text).pt_1p5()
        });
        v_flex()
            .flex_none()
            .gap_1()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(caption(place, cx).flex_1().min_w_0().truncate())
                    .child(
                        icon_button("close-release", IconName::X, "Close the details")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ReleaseEvent::Close))),
                    ),
            )
            .child(
                div()
                    .id("release-title")
                    .role(Role::Heading)
                    .aria_label(release.name.clone())
                    .text_size(TITLE)
                    .font_semibold()
                    .line_height(relative(1.25))
                    .child(release.name.clone()),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .text_size(BODY)
                    .text_color(health_color(health, cx))
                    .child(state_shape(health, cx))
                    .child(text!(state(release))),
            )
            .children(problem)
            .child(
                h_flex()
                    .gap_2()
                    .pt_1p5()
                    .child(
                        Button::new("upgrade")
                            .outline()
                            .small()
                            .label("Upgrade…")
                            .disabled(upgrade_obstacle.is_some())
                            .when_some(upgrade_obstacle, Button::tooltip)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(content) = &content else { return };
                                let event =
                                    ClusterEvent::UpgradeRelease(Box::new(content.content.clone()));
                                this.model.update(cx, |_, cx| cx.emit(event));
                            })),
                    )
                    .child(
                        Button::new("uninstall")
                            .outline()
                            .small()
                            .label("Uninstall…")
                            .disabled(obstacle.is_some())
                            .when_some(obstacle, Button::tooltip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let release = this.release.clone();
                                this.ask(
                                    |proposals| proposals.uninstall_release(&release),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = TABS.iter().position(|(tab, _)| *tab == self.tab);
        div()
            .flex_none()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                TabBar::new("release-tabs")
                    .underline()
                    .small()
                    .px_2()
                    .selected_index(selected.unwrap_or(0))
                    .children(TABS.map(|(_, label)| Tab::new().label(label)))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        if let Some((tab, _)) = TABS.get(*index) {
                            this.tab = *tab;
                            cx.notify();
                        }
                    })),
            )
    }

    fn render_overview(&self, content: &ReleaseContent) -> AnyElement {
        let release = &self.release;
        let updated = release.updated_at.map(|time| {
            let ago = format::ago(time, Timestamp::now());
            format!("{ago} ({})", format::date_time(time))
        });
        let chart = format!("{} {}", release.chart, release.chart_version);
        let mut rows = vec![fact("Chart", text!(chart))];
        if let Some(version) = &release.app_version {
            rows.push(fact("App version", text!(version.clone())));
        }
        rows.push(fact("Revision", text!(release.revision.to_string())));
        rows.extend(updated.map(|text| fact("Updated", text!(text))));
        rows.push(fact("Stored in", text!(store_name(release.store))));
        if !release.description.is_empty() {
            rows.push(fact("Last change", text!(release.description.clone())));
        }
        let notes = content.notes.trim();
        let notes = (!notes.is_empty()).then(|| {
            v_flex()
                .gap_2()
                .child(heading("Notes of the chart"))
                .child(paragraph(notes.to_owned()))
        });
        v_flex()
            .p_4()
            .gap_6()
            .child(facts(rows))
            .children(notes)
            .into_any_element()
    }

    fn render_values(&self, cx: &mut Context<Self>) -> AnyElement {
        let choice = |id: &'static str, label: &'static str, of_chart: bool| {
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .selected(self.has_chart_values == of_chart)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_values(of_chart, window, cx);
                }))
        };
        let bar = h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_2()
            .child(choice("own-values", "Your values", false))
            .child(choice("chart-values", "Defaults of the chart", true));
        v_flex()
            .size_full()
            .child(bar)
            .child(viewer(&self.values, "The values of the release"))
            .into_any_element()
    }

    fn render_revision(&self, release: &Release, cx: &mut Context<Self>) -> AnyElement {
        let revision = release.revision;
        let is_present = revision == self.release.revision;
        let theme = cx.theme();
        let border = theme.border;
        // The chart of an unreadable revision is not known.
        let title = if release.problem.is_some() {
            format!("Revision {revision}, unreadable")
        } else {
            let (chart, version) = (&release.chart, &release.chart_version);
            format!("Revision {revision}, {chart} {version}")
        };
        let time = release
            .updated_at
            .map(|time| format::ago(time, Timestamp::now()));
        let detail = [time, Some(release.description.clone())];
        let detail: Vec<String> = detail
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect();
        let changes = self.changes.get(&revision);
        let obstacle = self.obstacle(cx);
        v_flex()
            .id(("revision", revision))
            .gap_1()
            .py_3()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .text_size(BODY)
                    .child(state_shape(health(release), cx))
                    .child(
                        div()
                            .id("revision-title")
                            .role(Role::Label)
                            .aria_value(title.clone())
                            // The shape before the title shows the state.
                            .aria_description(state(release))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_medium()
                            .child(title),
                    )
                    .child(if is_present {
                        caption("Present", cx).into_any_element()
                    } else {
                        let release = release.clone();
                        let label = "Roll back…";
                        Button::new(("roll-back", revision))
                            .outline()
                            .small()
                            .label(label)
                            .accessibility_label(format!("{label}, revision {revision}"))
                            .disabled(obstacle.is_some())
                            .when_some(obstacle, Button::tooltip)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ask(
                                    |proposals| proposals.roll_back_release(&release),
                                    window,
                                    cx,
                                );
                            }))
                            .into_any_element()
                    }),
            )
            .child(caption(detail.join(" · "), cx))
            .children((!is_present).then(|| {
                let release = release.clone();
                let content = changes.map(|changes| match changes {
                    Loaded::Reading => caption("Reading the revision…", cx).into_any_element(),
                    Loaded::Failed(error) => caption(plain(error), cx).into_any_element(),
                    Loaded::Ready(differences) => differences.render(cx),
                });
                let title = "Changes since this revision";
                let label = format!("{title}, revision {revision}");
                Collapsible::new()
                    .open(changes.is_some())
                    .gap_1()
                    .child(
                        disclosure(("changes", revision), changes.is_some(), label, title, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_changes(&release, cx);
                            })),
                    )
                    .content(v_flex().children(content))
            }))
            .into_any_element()
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let area = |id: &'static str, content: AnyElement| {
            scroll_area(id, &self.scroll, |area| area.child(content)).into_any_element()
        };
        let failure = |title: &'static str, error: &Error| {
            explained(IconName::Ban, title, plain(error)).into_any_element()
        };
        if self.tab == ReleaseTab::History {
            return match &self.history {
                Loaded::Reading => reading("Reading the history…", cx).into_any_element(),
                Loaded::Failed(error) => failure("Cannot read the history", error),
                Loaded::Ready(history) => {
                    let rows: Vec<_> = history
                        .iter()
                        .map(|release| self.render_revision(release, cx))
                        .collect();
                    let list = v_flex().px_4().children(rows).into_any_element();
                    area("release-history", list)
                }
            };
        }
        let content = match &self.content {
            Loaded::Reading => return reading("Reading the release…", cx).into_any_element(),
            Loaded::Failed(error) => return failure("Cannot read the release", error),
            Loaded::Ready(content) => content.clone(),
        };
        match (self.tab, &content.manifest) {
            (ReleaseTab::Values, _) => self.render_values(cx),
            (ReleaseTab::Manifest, Ok(())) => v_flex()
                .size_full()
                .child(
                    caption("The values of Secrets are hidden.", cx)
                        .flex_none()
                        .px_4()
                        .py_2(),
                )
                .child(viewer(&self.manifest, "The objects of the release"))
                .into_any_element(),
            (ReleaseTab::Manifest, Err(error)) => failure("Cannot read the objects", error),
            _ => area("release-overview", self.render_overview(&content.content)),
        }
    }
}

/// Shows a text that the user can select but not change.
fn viewer(editor: &Entity<EditorState>, label: &'static str) -> impl IntoElement + use<> {
    div()
        .flex_1()
        .min_h_0()
        .child(code_editor(editor).readonly(true).aria_label(label))
}

impl Render for ReleaseDetails {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(cx);
        v_flex()
            .id("release-details")
            .test_support()
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_header(cx))
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().child(content))
    }
}
