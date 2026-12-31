//! The content of the dialog.

use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
        button::Button,
        checkbox::Checkbox,
        h_flex,
        input::{Input, Textarea},
        radio::{Radio, RadioGroup},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Timestamp;
use wheelhouse_core::{
    Changed, DrainPod, DrainProgress, Error, HELM_STOP_TIME, ObjectRef, RemainingPod, Revision,
};

use super::{Failure, Preview, Question, ReviewDialog, State, outcome::is_unconfirmed};
use crate::{
    assets::IconName,
    format,
    model::{diff::Document, proposal::Proposals, secret::comparable_yaml},
    theme::BODY,
    ui::{
        differences::Differences,
        elements::{banner, caption, commands, paragraph, plain, prose, reading, scroll_area},
        held_keys,
    },
};

/// The number of pods or fields with their names.
pub(super) const NAMES: usize = 6;
/// The height of a line in a list of pods in pixels.
const POD: f32 = 20.;
/// The largest height of a list of pods in pixels. A longer list scrolls.
const PODS: f32 = 160.;

/// Returns the content of the objects before and after a change.
pub(super) fn differences<'a>(
    changed: impl Iterator<Item = &'a Changed>,
    cx: &mut App,
) -> Differences {
    let documents: Vec<Document> = changed
        .map(|changed| {
            let old = changed.before.as_ref();
            let before = old.map(|object| comparable_yaml(object, None));
            let after = changed.after.as_ref();
            let after = after.map(|object| comparable_yaml(object, old));
            Document {
                name: format!("{}.yaml", changed.object.name()),
                before: before.unwrap_or_default(),
                after: after.unwrap_or_default(),
            }
        })
        .collect();
    Differences::new(&documents, cx)
}

/// Explains an error, and what the user must do after a lost answer. The dialog reads
/// the objects again after each failure.
pub(super) fn explain(error: &Error) -> String {
    if let Error::DrainStopped {
        node,
        remaining,
        error,
    } = error
    {
        let pods = remaining.iter().map(remaining_text).collect::<Vec<_>>();
        let (reason, state) = explain_stop(node, remaining.len(), error);
        return match pods.as_slice() {
            [] => format!("{reason} {state}"),
            pods => format!("{reason} {state}: {}", pods.join("; ")),
        };
    }
    let text = plain(error);
    if is_unconfirmed(error) {
        format!("{text}. Check the present state before another attempt")
    } else {
        text
    }
}

/// Tells why a drain stopped, and the state of the node after it.
fn explain_stop(node: &str, remaining: usize, error: &Error) -> (String, String) {
    let reason = match error {
        Error::Canceled => "You stopped the drain.".to_owned(),
        // The drain ran in part, so the usual text of the error would be wrong.
        Error::Outdated(reason) => format!("The drain stopped: {reason}."),
        error => format!("The drain stopped: {}.", plain(error)),
    };
    let pods = match remaining {
        0 => "No pod of the drain still runs".to_owned(),
        1 => "1 pod still runs".to_owned(),
        count => format!("{} still run", format::count(count, "pod")),
    };
    (reason, format!("{node} stays closed for new pods. {pods}"))
}

/// Describes a pod that a drain did not stop.
fn remaining_text(pod: &RemainingPod) -> String {
    let name = pod_text(&pod.pod);
    match &pod.wait_reason {
        Some(reason) => format!("{name} waits: {reason}"),
        None => name,
    }
}

/// Returns the name of a pod with its namespace. A node has the pods of all namespaces.
pub(super) fn pod_text(pod: &ObjectRef) -> String {
    match pod.namespace() {
        Some(namespace) => format!("{} in {namespace}", pod.name()),
        None => pod.name().to_owned(),
    }
}

/// Lists pods. A long list scrolls, and a long line continues below, because its end can
/// name the reason why a pod waits.
fn pod_list(
    id: &'static str,
    title: &str,
    pods: &[String],
    scroll: &ScrollHandle,
) -> impl IntoElement + use<> {
    let label = format!("{title}: {}", pods.join(", "));
    let rows = pods.iter().map(|pod| {
        div()
            .line_height(px(POD))
            .flex_none()
            .child(SharedString::from(pod.clone()))
    });
    let rows = v_flex().text_size(BODY).children(rows);
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(label)
        .flex()
        .flex_col()
        .max_h(px(PODS))
        .child(scroll_area("pods", scroll, |area| area.child(rows)))
}

/// Shows a field with its name.
fn field(name: &'static str, input: impl IntoElement, cx: &App) -> impl IntoElement {
    v_flex().gap_1p5().child(caption(name, cx)).child(input)
}

/// Returns some names, and the number of the others.
fn names(names: impl ExactSizeIterator<Item = String>) -> String {
    let more = names.len().saturating_sub(NAMES);
    let mut text = names.take(NAMES).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text
}

impl ReviewDialog {
    fn render_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_working = self.is_working();
        match &self.question {
            Question::Ready(_) => None,
            Question::Scale {
                current, replicas, ..
            } => Some(
                v_flex()
                    .gap_1p5()
                    .child(caption("Number of pods", cx))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                div().w_24().child(
                                    Input::new(replicas)
                                        .disabled(is_working)
                                        .aria_label("Number of pods"),
                                ),
                            )
                            .child(caption(format!("Now {current}"), cx)),
                    )
                    .into_any_element(),
            ),
            Question::RollBack {
                revisions,
                selected,
                ..
            } => Some(match revisions {
                None => reading("Reading the history…", cx)
                    .h_16()
                    .into_any_element(),
                Some(Err(error)) => self.render_error(error, cx),
                Some(Ok(revisions)) => self.render_revisions(revisions, *selected, cx),
            }),
            Question::Drain { plan, options, .. } => Some(match plan {
                None => reading("Reading the pods…", cx).h_16().into_any_element(),
                Some(Err(error)) => self.render_error(error, cx),
                Some(Ok(plan)) if plan.pods.is_empty() => return None,
                Some(Ok(plan)) => {
                    let title = "The drain stops these pods";
                    let pods = plan.pods.iter().map(|pod| pod_text(&pod.pod));
                    let pods = pods.collect::<Vec<_>>();
                    let options = (options.deletes_local_data, options.deletes_unmanaged);
                    v_flex()
                        .gap_4()
                        .child(v_flex().gap_1p5().child(caption(title, cx)).child(pod_list(
                            "drain-pods",
                            title,
                            &pods,
                            &self.pods,
                        )))
                        .children(self.render_losses(&plan.pods, options, cx))
                        .into_any_element()
                }
            }),
            Question::Key {
                object,
                key,
                value,
                is_known,
            } => {
                let is_secret = object.resource.kind == "Secret";
                let name = if is_secret && *is_known {
                    "New value. The present value stays hidden"
                } else {
                    "Value"
                };
                Some(
                    v_flex()
                        .gap_4()
                        .child(field(
                            "Key",
                            Input::new(key)
                                .readonly(*is_known)
                                .disabled(is_working)
                                .aria_label("Key"),
                            cx,
                        ))
                        .child(field(
                            name,
                            held_keys::long_text(
                                Textarea::new(value)
                                    .disabled(is_working)
                                    .aria_label("Value"),
                            ),
                            cx,
                        ))
                        .into_any_element(),
                )
            }
            Question::Apply { is_forced, .. } => {
                let is_conflict = matches!(self.preview, Preview::Failed(Error::Conflict { .. }));
                (is_conflict || *is_forced).then(|| {
                    Checkbox::new("force-conflicts")
                        .label("Take over the fields that other programs manage")
                        .checked(*is_forced)
                        .disabled(is_working)
                        .on_change(cx.listener(|this, is_checked: &bool, _, cx| {
                            let change = |question: &mut Question| {
                                if let Question::Apply { is_forced, .. } = question {
                                    *is_forced = *is_checked;
                                }
                            };
                            this.answer(change, cx);
                        }))
                        .into_any_element()
                })
            }
        }
    }

    fn render_revisions(
        &self,
        revisions: &[Revision],
        selected: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let earlier: Vec<&Revision> = revisions
            .iter()
            .filter(|revision| !revision.is_current)
            .collect();
        if earlier.is_empty() {
            return paragraph("The cluster has no earlier revision.").into_any_element();
        }
        let now = Timestamp::now();
        let numbers: Vec<u64> = earlier.iter().map(|revision| revision.number).collect();
        let position = numbers.iter().position(|number| Some(*number) == selected);
        let choices = earlier.iter().map(|revision| {
            let age = revision.created_at.map(|time| format::ago(time, now));
            let mut text = format!("Revision {}", revision.number);
            for part in [age, revision.change_cause.clone()].into_iter().flatten() {
                text.push_str(", ");
                text.push_str(&part);
            }
            text.push_str(": ");
            text.push_str(&revision.images.join(", "));
            Radio::new(("revision", revision.number as usize)).label(SharedString::from(text))
        });
        RadioGroup::vertical("revisions")
            .children(choices)
            .selected_index(position)
            .disabled(self.is_working())
            .on_change(cx.listener(move |this, index: &usize, _, cx| {
                let change = |question: &mut Question| {
                    if let Question::RollBack { selected, .. } = question {
                        *selected = numbers.get(*index).copied();
                    }
                };
                this.answer(change, cx);
            }))
            .into_any_element()
    }

    /// Asks for the pods that lose something. Returns `None` if no pod does.
    fn render_losses(
        &self,
        pods: &[DrainPod],
        (deletes_data, deletes_unmanaged): (bool, bool),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_working = self.is_working();
        let select = |is_affected: fn(&DrainPod) -> bool| {
            let affected: Vec<String> = pods
                .iter()
                .filter(|pod| is_affected(pod))
                .map(|pod| pod.pod.name().to_owned())
                .collect();
            (!affected.is_empty()).then(|| names(affected.into_iter()))
        };
        let local = select(|pod| pod.has_local_data).map(|names| {
            Checkbox::new("delete-local-data")
                .label(SharedString::from(format!(
                    "Delete the temporary files of {names}"
                )))
                .checked(deletes_data)
                .disabled(is_working)
                .on_change(cx.listener(|this, is_checked: &bool, _, cx| {
                    let change = |question: &mut Question| {
                        if let Question::Drain { options, .. } = question {
                            options.deletes_local_data = *is_checked;
                        }
                    };
                    this.answer(change, cx);
                }))
        });
        let unmanaged = select(|pod| pod.is_unmanaged).map(|names| {
            Checkbox::new("delete-unmanaged")
                .label(SharedString::from(format!(
                    "Delete {names}. Nothing starts these pods again"
                )))
                .checked(deletes_unmanaged)
                .disabled(is_working)
                .on_change(cx.listener(|this, is_checked: &bool, _, cx| {
                    let change = |question: &mut Question| {
                        if let Question::Drain { options, .. } = question {
                            options.deletes_unmanaged = *is_checked;
                        }
                    };
                    this.answer(change, cx);
                }))
        });
        (local.is_some() || unmanaged.is_some()).then(|| {
            v_flex()
                .gap_2()
                .children(local)
                .children(unmanaged)
                .into_any_element()
        })
    }

    fn render_progress(&self, progress: &DrainProgress, cx: &App) -> AnyElement {
        let left = progress.remaining.len();
        let done = progress.total.saturating_sub(left);
        let rows = progress.remaining.iter().take(NAMES).map(|pod| {
            let state = match &pod.wait_reason {
                Some(reason) => format!("waits: {reason}"),
                None => "ends".to_owned(),
            };
            h_flex()
                .items_start()
                .gap_2()
                .text_size(BODY)
                .child(
                    div()
                        .max_w_1_2()
                        .flex_none()
                        .truncate()
                        .child(pod.pod.name().to_owned()),
                )
                .child(div().flex_1().min_w_0().child(caption(state, cx)))
        });
        v_flex()
            .gap_2()
            .child(div().text_size(BODY).font_medium().child(format!(
                "{done} of {} left the node",
                format::count(progress.total, "pod")
            )))
            .children(rows)
            .when(left > NAMES, |this| {
                this.child(caption(format!("and {} more", left - NAMES), cx))
            })
            .into_any_element()
    }

    /// Shows how many objects changed, and why the others did not.
    fn render_failure(&self, failure: &Failure, cx: &Context<Self>) -> AnyElement {
        let Some(progress) = failure.progress() else {
            let errors = failure.errors.iter();
            let errors = errors.map(|(_, error)| self.render_error(error, cx));
            return v_flex().gap_2().children(errors).into_any_element();
        };
        let rows: Vec<String> = failure
            .errors
            .iter()
            .take(NAMES)
            .map(|(name, error)| format!("{name}: {}", explain(error)))
            .collect();
        let label = [progress.clone()].into_iter().chain(rows.clone());
        let label = label.collect::<Vec<_>>().join(". ");
        let more = failure.errors.len().saturating_sub(NAMES);
        banner(
            IconName::OctagonAlert,
            cx.theme().red,
            v_flex()
                .gap_1()
                .child(
                    div()
                        .id("review-failure")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(label)
                        .font_medium()
                        .child(progress),
                )
                .children(rows)
                .when(more > 0, |this| this.child(format!("and {more} more"))),
            cx,
        )
        .into_any_element()
    }

    /// Shows the state of the node after a drain that stopped, and the way back.
    fn render_stopped_drain(
        &self,
        error: &Error,
        (node, remaining, reason): (&str, &[RemainingPod], &Error),
        cx: &Context<Self>,
    ) -> AnyElement {
        let (reason, state) = explain_stop(node, remaining.len(), reason);
        let pods = remaining.iter().map(remaining_text).collect::<Vec<_>>();
        let pods = (!pods.is_empty()).then(|| {
            let title = "These pods still run";
            pod_list("remaining-pods", title, &pods, &self.remaining_pods)
        });
        let way_back = Proposals::new(self.model.read(cx)).set_schedulable(node, true);
        let node = node.to_owned();
        banner(
            IconName::OctagonAlert,
            cx.theme().red,
            v_flex()
                .gap_2()
                .child(
                    v_flex()
                        .id("review-error")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(explain(error))
                        .child(reason)
                        .child(format!("{state}.")),
                )
                .children(pods)
                .child("Drain the node again to continue. This command opens it for new pods:")
                .child(commands("copy-uncordon", &way_back.commands, cx))
                .child(
                    h_flex().child(
                        Button::new("uncordon")
                            .outline()
                            .small()
                            .label("Uncordon…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.uncordon(&node, window, cx);
                            })),
                    ),
                ),
            cx,
        )
        .into_any_element()
    }

    fn render_error(&self, error: &Error, cx: &Context<Self>) -> AnyElement {
        if let Error::DrainStopped {
            node,
            remaining,
            error: reason,
        } = error
        {
            return self.render_stopped_drain(error, (node, remaining, reason), cx);
        }
        let fields = match error {
            Error::Conflict { fields, .. } => fields.as_slice(),
            _ => &[],
        };
        let rows = fields.iter().take(NAMES).map(|conflict| {
            let manager = conflict.manager.as_deref().unwrap_or("another program");
            prose(&format!("`{}` belongs to {manager}", conflict.field), cx)
        });
        let more = fields.len().saturating_sub(NAMES);
        let text = explain(error);
        banner(
            IconName::OctagonAlert,
            cx.theme().red,
            v_flex()
                .id("review-error")
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .gap_1()
                .child(text)
                .children(rows)
                .when(more > 0, |this| {
                    this.child(format!("and {more} more fields"))
                }),
            cx,
        )
        .into_any_element()
    }
}

impl Render for ReviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let question = self.render_question(cx);
        let proposal = self.proposal.as_ref();
        let explanation = proposal.map(|proposal| {
            paragraph(proposal.explanation.clone())
                .id("explanation")
                .test_support()
                .role(Role::Paragraph)
                .aria_label(proposal.explanation.clone())
        });
        let failure = match &self.state {
            State::Failed(failure) => Some(failure),
            _ => None,
        };
        // The check after a failure can find the same problem.
        let is_known = |error: &Error| {
            failure.is_some_and(|failure| failure.errors.iter().any(|(_, known)| known == error))
        };
        let rejection = match &self.preview {
            Preview::Failed(error) if !is_known(error) => Some(self.render_error(error, cx)),
            _ => None,
        };
        let failure = failure.map(|failure| self.render_failure(failure, cx));
        // The user can confirm a drain while the cluster still checks it.
        let is_checking = matches!(self.preview, Preview::Waiting)
            || (self.question.is_checking() && !self.is_working());
        let checking = is_checking.then(|| {
            let text = "The cluster checks the change…";
            div()
                .id("checking")
                .test_support()
                .role(Role::Status)
                .aria_label(text)
                .child(caption(text, cx))
        });
        let progress = match &self.state {
            State::Working(Some(progress)) => Some(self.render_progress(progress, cx)),
            _ => None,
        };
        let stopping = self.is_stopping().then(|| {
            let text = format!(
                "Helm has at most {} seconds to store the state of the release.",
                HELM_STOP_TIME.as_secs()
            );
            paragraph(text.clone())
                .id("stopping")
                .test_support()
                .role(Role::Status)
                .aria_label(text)
        });
        let obstacle = self
            .obstacle(cx)
            .map(|text| banner(IconName::Lock, cx.theme().yellow, text, cx));
        let name = proposal
            .and_then(|proposal| proposal.name.clone())
            .map(|name| {
                v_flex()
                    .gap_1p5()
                    .child(caption(format!("Type {name} to confirm"), cx))
                    .child(
                        Input::new(&self.name)
                            .disabled(self.is_working())
                            .aria_label("The name of the object"),
                    )
            });
        let lines = proposal.map(|proposal| proposal.commands.clone());
        let lines = lines.filter(|lines| !lines.is_empty()).map(|lines| {
            v_flex()
                .gap_1p5()
                .child(caption("The same change in a terminal", cx))
                .child(commands("copy-command", &lines, cx))
        });
        v_flex()
            .gap_4()
            .pt_2()
            .children(question)
            .children(explanation)
            .children(obstacle)
            .children(failure)
            .children(rejection)
            .children(self.render_checks(cx))
            .children(self.render_notices(cx))
            .children(self.diff.as_ref().map(|diff| diff.render(cx)))
            .children(checking)
            .children(lines)
            .children(name)
            .children(progress)
            .children(stopping)
    }
}
