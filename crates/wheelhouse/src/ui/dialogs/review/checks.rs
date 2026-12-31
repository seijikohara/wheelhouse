//! The answers of the cluster to the check of a deletion or of a drain.

use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, StyledExt as _, v_flex},
    div,
    prelude::FluentBuilder as _,
};
use wheelhouse_core::{Check, ReviewedChange};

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
        let mut lines = lines.into_iter();
        let label = lines.clone().collect::<Vec<_>>().join(". ");
        let first = lines.next().unwrap_or_default();
        let content = v_flex()
            .id("review-checks")
            .test_support()
            .role(Role::Status)
            .aria_label(label)
            .gap_1()
            .child(
                div()
                    .when(has_refusal, |this| this.font_medium())
                    .child(first),
            )
            .children(lines);
        let banner = banner(IconName::TriangleAlert, cx.theme().yellow, content, cx);
        Some(banner.into_any_element())
    }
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
