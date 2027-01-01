//! The problems of the cluster with their causes and their solutions.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use futures_util::StreamExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    Window,
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
        alert::AlertVariant,
        button::{Button, ButtonVariants as _},
        collapsible::Collapsible,
        h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative, text,
};
use jiff::Timestamp;
use wheelhouse_core::{LogQuery, LogUpdate};
use wheelhouse_insight::{Evidence, Finding, LogClue, Severity, explain_log};

use crate::{
    assets::IconName,
    format,
    model::{ClusterModel, Destination, DetailTab, Item, chain::chain},
    theme::{BODY, CAPTION, TITLE, severity_color},
    ui::{
        broken_chain::broken_chain,
        elements::{
            alert, button_caption, caption, code, disclosure, empty_actions, explained,
            interruption, plain, prose, reading, scroll_area,
        },
    },
};

/// The widest content. A longer line is hard to read.
const WIDTH: f32 = 920.;
/// The number of lines that the app reads for the explanation of a log.
const LOG_TAIL: u32 = 200;

pub struct AttentionPage {
    model: Entity<ClusterModel>,
    severity: Option<Severity>,
    /// The problems whose evidence is open, by their key.
    open: HashSet<String>,
    /// The explanations of the logs. `None` means that the log explains nothing, or
    /// that the app still reads it.
    clues: HashMap<String, Option<LogClue>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl Focusable for AttentionPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AttentionPage {
    pub fn new(model: Entity<ClusterModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this: &mut Self, _, cx| {
            this.read_logs(cx);
            cx.notify();
        });
        let mut this = Self {
            model,
            severity: None,
            open: HashSet::new(),
            clues: HashMap::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        };
        this.read_logs(cx);
        this
    }

    fn reconnect(&self, cx: &mut Context<Self>) {
        self.model.update(cx, ClusterModel::reconnect);
    }

    /// Looks for known errors in the logs of new problems.
    fn read_logs(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(api) = model.api() else { return };
        let findings: Vec<Arc<Finding>> = model.insight().findings().cloned().collect();
        self.clues
            .retain(|key, _| findings.iter().any(|finding| finding.key == *key));
        for finding in findings {
            let Some(target) = &finding.logs else {
                continue;
            };
            if self.clues.contains_key(&finding.key) {
                continue;
            }
            let Some(pod) = self.model.read(cx).resolve(&target.pod) else {
                continue;
            };
            self.clues.insert(finding.key.clone(), None);
            let query = LogQuery {
                container: Some(target.container.clone()),
                is_previous: target.previous,
                tail: Some(LOG_TAIL),
                ..LogQuery::default()
            };
            let mut updates = api.logs(&pod, &query);
            let work = cx.background_spawn(async move {
                let mut text = String::new();
                while let Some(update) = updates.next().await {
                    if let LogUpdate::Lines(lines) = update {
                        for line in lines {
                            text.push_str(&line.text);
                            text.push('\n');
                        }
                    }
                }
                explain_log(&text)
            });
            let key = finding.key.clone();
            cx.spawn(async move |this, cx| {
                let clue = work.await;
                // The user can close the page.
                let _ = this.update(cx, |this, cx| {
                    if let Some(known) = this.clues.get_mut(&key) {
                        *known = clue;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn show(&self, destination: Destination, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.show(destination, cx));
    }

    fn render_header(&self, items: &[Item], cx: &mut Context<Self>) -> impl IntoElement {
        let place = self.model.read(cx).namespace_phrase();
        let open = || items.iter().filter(|item| item.resolved_at.is_none());
        let count = open().count();
        let title = format!("{} in {place}", format::count(count, "problem"));
        let filter = |severity: Severity, id: &'static str| {
            let name = severity_name(severity);
            let count = open()
                .filter(|item| item.finding.severity == severity)
                .count();
            let count = format::digits(count);
            let is_active = self.severity == Some(severity);
            Button::new(id)
                .ghost()
                .small()
                .selected(is_active)
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Icon::new(severity_icon(severity))
                                .small()
                                .text_color(severity_color(severity, cx)),
                        )
                        .child(name)
                        .child(button_caption(count.clone(), cx)),
                )
                .accessibility_label(format!("{count} {name}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.severity = (!is_active).then_some(severity);
                    cx.notify();
                }))
        };
        h_flex()
            .flex_wrap()
            .gap_3()
            .child(
                div()
                    .id("attention-title")
                    .test_support()
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .text_size(TITLE)
                    .font_semibold()
                    .child(title),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(filter(Severity::Critical, "critical"))
                    .child(filter(Severity::Warning, "warning")),
            )
    }

    fn render_item(&self, index: usize, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let finding = &item.finding;
        let is_resolved = item.resolved_at.is_some();
        let links = chain(finding, self.model.read(cx).insight().relations());
        let theme = cx.theme();
        let (border, color) = (theme.border, severity_color(finding.severity, cx));
        let since = finding
            .since
            .map(|time| format!("Since {}", format::ago(time, Timestamp::now())));
        let icon = if is_resolved {
            Icon::new(IconName::Check).text_color(theme.muted_foreground)
        } else {
            Icon::new(severity_icon(finding.severity)).text_color(color)
        };
        v_flex()
            .id(SharedString::from(finding.key.clone()))
            .gap_4()
            .py_6()
            .border_t_1()
            .border_color(border)
            .when(is_resolved, |this| this.opacity(0.55))
            .child(broken_chain(index, links, is_resolved, &self.model, cx))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(div().flex_none().pt_0p5().child(icon.small()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(gpui_kit::rems(0.9375))
                                    .font_semibold()
                                    .child(prose(&finding.title, cx).when(!is_resolved, |this| {
                                        this.aria_description(severity_name(finding.severity))
                                    })),
                            )
                            .child(match since {
                                _ if is_resolved => caption("Resolved", cx),
                                Some(since) => caption(since, cx),
                                None => div(),
                            }),
                    )
                    .when(!is_resolved, |this| {
                        this.child(
                            div()
                                .pl_6()
                                .text_size(BODY)
                                .line_height(relative(1.5))
                                .child(prose(&finding.explanation, cx)),
                        )
                    }),
            )
            .when(!is_resolved, |this| {
                this.children(self.render_clue(finding, cx))
                    .child(self.render_steps(index, finding, cx))
                    .children(self.render_evidence(index, finding, cx))
            })
            .into_any_element()
    }

    /// Shows the line of the log that names the reason.
    fn render_clue(&self, finding: &Finding, cx: &mut Context<Self>) -> Option<AnyElement> {
        let clue = self.clues.get(&finding.key)?.as_ref()?;
        let theme = cx.theme();
        Some(
            v_flex()
                .ml_6()
                .gap_1p5()
                .p_3()
                .rounded(theme.radius)
                .bg(theme.muted)
                .child(caption("The log names a reason", cx))
                .child(
                    code(clue.line.clone(), cx)
                        .text_size(CAPTION)
                        .line_height(relative(1.45))
                        .line_clamp(3),
                )
                .child(
                    div()
                        .text_size(BODY)
                        .line_height(relative(1.5))
                        .child(prose(&clue.explanation, cx)),
                )
                .into_any_element(),
        )
    }

    fn render_steps(
        &self,
        index: usize,
        finding: &Finding,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let model = self.model.read(cx);
        let mut has_logs = finding.logs.as_ref().and_then(|target| {
            let pod = model.resolve(&target.pod)?;
            let (label, place) = if target.previous {
                (
                    "Show the logs of the last crash",
                    Destination::CrashLog(pod, target.container.clone()),
                )
            } else {
                ("Show the logs", Destination::Object(pod, DetailTab::Logs))
            };
            Some((label.to_owned(), place))
        });
        let steps: Vec<_> = finding
            .next_steps
            .iter()
            .map(|step| {
                // The step about the log has the button of the log.
                let is_log = step.text.to_lowercase().contains("log");
                let target = if is_log { has_logs.take() } else { None };
                let target = target.or_else(|| {
                    let object = model.resolve(step.object.as_ref()?)?;
                    let label = format!("Open the {}", object.resource.kind);
                    Some((label, Destination::Object(object, DetailTab::Overview)))
                });
                (step.text.clone(), target)
            })
            .collect();
        let rows = steps
            .into_iter()
            .chain(has_logs.map(|(label, place)| {
                (
                    "Read what the program wrote.".to_owned(),
                    Some((label, place)),
                )
            }))
            .enumerate()
            .map(|(number, (text, target))| {
                h_flex()
                    .id(("step", number))
                    .items_start()
                    .gap_2()
                    .text_size(BODY)
                    .line_height(relative(1.5))
                    .child(
                        div()
                            .flex_none()
                            .w_4()
                            .text_color(cx.theme().muted_foreground)
                            .child(text!(format!("{}.", number + 1))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .items_start()
                            .gap_1p5()
                            .child(prose(&text, cx))
                            .children(target.map(|(label, place)| {
                                Button::new(SharedString::from(format!("step-{index}-{number}")))
                                    .outline()
                                    .small()
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.show(place.clone(), cx);
                                    }))
                            })),
                    )
            });
        v_flex().pl_6().gap_2p5().children(rows)
    }

    /// Shows the facts that lead to the problem.
    fn render_evidence(
        &self,
        index: usize,
        finding: &Finding,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if finding.evidence.is_empty() {
            return None;
        }
        let key = finding.key.clone();
        let is_open = self.open.contains(&key);
        let rows = finding.evidence.iter().filter(|_| is_open);
        let rows = rows.enumerate().map(|(position, evidence)| {
            let (source, value, detail) = match evidence {
                Evidence::Event {
                    object,
                    reason,
                    message,
                    count,
                    ..
                } => (
                    format!("Event {reason} of {} {}", object.kind, object.name),
                    message.clone(),
                    (*count > 1).then(|| format!("{count} times")),
                ),
                Evidence::Field {
                    object,
                    path,
                    value,
                } => (
                    format!("{path} of {} {}", object.kind, object.name),
                    value.clone(),
                    None,
                ),
            };
            v_flex()
                .id(("fact", position))
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(caption(source, cx))
                        .children(detail.map(|detail| caption(detail, cx))),
                )
                .child(
                    code(value, cx)
                        .text_size(CAPTION)
                        .line_height(relative(1.45)),
                )
        });
        let title = format!("What the cluster reports ({})", finding.evidence.len());
        Some(
            Collapsible::new()
                .open(is_open)
                .pl_5()
                .gap_2()
                .child(
                    disclosure(("evidence", index), is_open, title.clone(), title, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if !this.open.remove(&key) {
                                this.open.insert(key.clone());
                            }
                            cx.notify();
                        }),
                    ),
                )
                .content(v_flex().pl_6().gap_3().children(rows))
                .into_any_element(),
        )
    }
}

/// Returns the meaning of the color and the shape of the icon.
fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "Broken now",
        Severity::Warning => "Needs a look",
    }
}

fn severity_icon(severity: Severity) -> IconName {
    match severity {
        Severity::Critical => IconName::OctagonAlert,
        Severity::Warning => IconName::TriangleAlert,
    }
}

impl Render for AttentionPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let items = model.insight().items().to_vec();
        let place = model.namespace_phrase();
        let error = model.interruption().cloned();
        let unreadable = model.unreadable_kinds();
        let content = if let (Some(error), false) = (&error, model.insight().is_ready()) {
            let reconnect = Button::new("reconnect")
                .outline()
                .label("Reconnect")
                .on_click(cx.listener(|this, _, _, cx| this.reconnect(cx)));
            explained(
                IconName::Unplug,
                "The cluster does not answer",
                plain(error),
            )
            .content(empty_actions(reconnect))
            .into_any_element()
        } else if !model.insight().is_ready() {
            reading("Looking at the cluster…", cx).into_any_element()
        } else if items.is_empty() && error.is_some() {
            explained(
                IconName::Unplug,
                "No known problem",
                format!(
                    "Wheelhouse found no problem in {place} before the interruption. New \
                     problems appear after the next contact."
                ),
            )
            .into_any_element()
        } else if items.is_empty() {
            // A problem can be in an object that the app cannot read.
            let title = if unreadable.is_empty() {
                "Everything runs"
            } else {
                "No known problem"
            };
            explained(
                IconName::ShipWheel,
                title,
                format!("Wheelhouse found no problem in {place}, and watches for new ones."),
            )
            .into_any_element()
        } else {
            let shown = items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    self.severity
                        .is_none_or(|severity| item.finding.severity == severity)
                })
                .map(|(index, item)| self.render_item(index, item, cx))
                .collect::<Vec<_>>();
            let has_none = shown.is_empty();
            let content = v_flex()
                .w_full()
                .max_w(px(WIDTH))
                .px_6()
                .pt_6()
                .pb_8()
                .child(div().pb_5().child(self.render_header(&items, cx)))
                .children(shown)
                .when(has_none, |this| {
                    this.child(caption("No problem of this kind", cx).py_4())
                });
            scroll_area("attention", &self.scroll, |area| area.child(content)).into_any_element()
        };
        let model = self.model.read(cx);
        let since = model.interrupted_at();
        let interruption = error.filter(|_| model.insight().is_ready()).map(|error| {
            let reconnect = cx.listener(|this, _: &ClickEvent, _, cx| this.reconnect(cx));
            let banner = interruption("reconnect", since, &error, reconnect, cx);
            div().flex_none().px_6().pt_4().child(banner)
        });
        let is_noted = !unreadable.is_empty() && model.insight().is_ready();
        let note = is_noted.then(|| {
            let text = format!(
                "You have no permission to read the {}, so problems there stay hidden.",
                unreadable.join(", ")
            );
            let id = "unreadable-kinds";
            let note = alert(id, IconName::Ban, AlertVariant::Default, text);
            div().flex_none().px_6().pt_4().child(note)
        });
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .children(interruption)
            .children(note)
            .child(div().flex_1().min_h_0().child(content))
    }
}
