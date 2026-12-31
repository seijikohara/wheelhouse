//! The answers of the cluster to the check of a change, and what the user must know about
//! the change.

use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, StyledExt as _, v_flex},
    div,
    prelude::FluentBuilder as _,
};
use wheelhouse_core::{Check, Notice, Owner, ReviewedChange};

use super::{
    Preview, Question, ReviewDialog,
    parts::{NAMES, explain, pod_text},
};
use crate::{assets::IconName, format, ui::elements::banner};

/// The answers that differ from an acceptance.
#[derive(Debug, Default, PartialEq, Eq)]
struct Answers {
    /// The word for one check, such as "deletion".
    noun: &'static str,
    total: usize,
    /// The refused objects with the reasons.
    refused: Vec<String>,
    /// The reasons why there is no answer.
    unavailable: Vec<String>,
}

impl Answers {
    fn new<'a>(noun: &'static str, checks: impl IntoIterator<Item = (String, &'a Check)>) -> Self {
        let mut answers = Self {
            noun,
            ..Self::default()
        };
        for (name, check) in checks {
            answers.total += 1;
            match check {
                Check::Accepted => {}
                Check::Refused(error) => {
                    answers.refused.push(format!("{name}: {}", explain(error)));
                }
                Check::Unavailable(reason) => answers.unavailable.push(reason.clone()),
            }
        }
        answers
    }

    /// Returns "the deletion", or "2 of 3 deletions".
    fn share(&self, count: usize) -> String {
        match self.total {
            1 => format!("the {}", self.noun),
            total => format!("{count} of {}", format::count(total, self.noun)),
        }
    }

    fn refusal(&self) -> Option<String> {
        let count = self.refused.len();
        (count > 0).then(|| format!("The cluster refuses {} now", self.share(count)))
    }

    /// Tells how many objects have no answer, with the first reason.
    fn gap(&self) -> Option<String> {
        let reason = self.unavailable.first()?;
        let share = self.share(self.unavailable.len());
        Some(format!("The cluster did not check {share}. {reason}"))
    }

    /// Returns the texts for the screen.
    fn lines(&self) -> Vec<String> {
        let more = self.refused.len().saturating_sub(NAMES);
        let refused = self.refused.iter().take(NAMES).cloned();
        self.refusal()
            .into_iter()
            .chain(refused)
            .chain((more > 0).then(|| format!("and {more} more")))
            .chain(self.gap())
            .collect()
    }
}

impl ReviewDialog {
    /// Shows the objects that the cluster would not delete or evict now. The answer can
    /// change at any time, so it does not block the button.
    pub(super) fn render_checks(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.is_working() {
            return None;
        }
        let answers = match (&self.question, &self.preview) {
            (
                Question::Drain {
                    plan: Some(Ok(plan)),
                    checks,
                    ..
                },
                _,
            ) => {
                let names = plan.pods.iter().map(|pod| pod_text(&pod.pod));
                Answers::new("eviction", names.zip(checks.iter().flatten()))
            }
            (_, Preview::Ready(reviewed)) => {
                let checks = reviewed.iter().map(|reviewed: &ReviewedChange| {
                    let changed = reviewed.effect().first();
                    let name = changed.map(|changed| changed.object.name().to_owned());
                    (name.unwrap_or_default(), reviewed.check())
                });
                Answers::new("deletion", checks)
            }
            _ => return None,
        };
        let lines = answers.lines();
        if lines.is_empty() {
            return None;
        }
        let has_refusal = !answers.refused.is_empty();
        Some(render_lines("review-checks", lines, has_refusal, cx))
    }

    /// Shows the end of the sign-in, and how to start the change despite it.
    pub(super) fn render_sign_in_end(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (end, change) = (self.sign_in_end?, self.helm_change()?);
        let button = &self.proposal.as_ref()?.button;
        let lines = vec![
            format!("The sign-in ends at {}", format::time_of_day(end)),
            change.result_of_sign_in_end(),
            format!(
                "The {} did not start. To start it, click {button} again",
                change.noun()
            ),
        ];
        Some(render_lines("sign-in-end", lines, true, cx))
    }

    /// Shows what the user must know about a manifest that the cluster accepts.
    pub(super) fn render_notices(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let Preview::Ready(reviewed) = &self.preview else {
            return None;
        };
        let notices = reviewed.iter().flat_map(ReviewedChange::notices);
        let mut lines: Vec<String> = notices.map(notice_text).collect();
        let more = lines.len().saturating_sub(NAMES);
        lines.truncate(NAMES);
        lines.extend((more > 0).then(|| format!("and {more} more")));
        (!lines.is_empty()).then(|| render_lines("review-notices", lines, false, cx))
    }
}

/// Explains a notice, and its result for the user.
fn notice_text(notice: &Notice) -> String {
    let name = |owner: &Owner| format!("{} {}", owner.kind, owner.name);
    match notice {
        Notice::Ending(object) => format!(
            "The cluster already deletes the {} {}. The change applies only until the object \
             disappears",
            object.resource.kind,
            object.name()
        ),
        Notice::LostOwner { object, owner } => format!(
            "{object}: The owner {} does not exist, so the new object has no reference to it",
            name(owner)
        ),
        Notice::Controlled { object, owner } => format!(
            "{object}: The {} can replace the deleted object itself. The cluster can then \
             delete one of the two objects",
            name(owner)
        ),
        Notice::UnknownOwner {
            object,
            owner,
            error,
        } => format!(
            "{object}: Wheelhouse did not find out whether the owner {} exists. Without the \
             owner, the cluster deletes the new object. {}",
            name(owner),
            explain(error)
        ),
    }
}

/// Shows some lines in a warning. The first one can be a title.
fn render_lines(
    id: &'static str,
    lines: Vec<String>,
    has_title: bool,
    cx: &Context<ReviewDialog>,
) -> AnyElement {
    let label = lines.join(". ");
    let mut lines = lines.into_iter();
    let first = lines.next().unwrap_or_default();
    let content = v_flex()
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(label)
        .gap_1()
        .child(
            div()
                .when(has_title, |this| this.font_medium())
                .child(first),
        )
        .children(lines);
    banner(IconName::TriangleAlert, cx.theme().yellow, content, cx).into_any_element()
}

#[cfg(test)]
mod tests {
    use wheelhouse_core::Error;

    use super::*;

    #[test]
    fn a_long_list_of_refusals_has_an_end() {
        let refused = Check::Refused(Error::Forbidden("a".to_owned()));
        let checks = |count: usize| {
            let names = (0..count).map(|index| (format!("web-{index}"), &refused));
            Answers::new("deletion", names).lines()
        };
        assert_eq!(
            checks(1),
            [
                "The cluster refuses the deletion now",
                "web-0: You have no permission: a"
            ]
        );
        let many = checks(NAMES + 2);
        assert_eq!(many.len(), NAMES + 2);
        assert_eq!(many[0], "The cluster refuses 8 of 8 deletions now");
        assert_eq!(many[NAMES + 1], "and 2 more");
        assert!(
            Answers::new("eviction", [("a".to_owned(), &Check::Accepted)])
                .lines()
                .is_empty()
        );
    }
}
