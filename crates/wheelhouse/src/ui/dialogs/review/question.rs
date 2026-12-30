//! The parts of a change that the user decides in the dialog.

use std::{mem, sync::Arc};

use gpui_kit::{
    App, AppContext as _, Entity, FocusHandle, Focusable as _, Window,
    component::input::{InputState, TextareaState},
};
use wheelhouse_core::{
    Changed, Control, DrainOptions, DrainPlan, Error, Object, ObjectRef, Revision,
};

use crate::{
    engine::Api,
    model::proposal::{Proposal, Proposals},
};

/// The largest number of pods that the dialog accepts. A typing error with more digits
/// would stop a cluster.
const MOST_PODS: u32 = 1_000;

/// A change with the parts that the user decides.
pub enum Question {
    /// The user decides nothing.
    Ready(Box<Proposal>),
    Scale {
        object: ObjectRef,
        current: u32,
        replicas: Entity<InputState>,
    },
    RollBack {
        object: ObjectRef,
        revisions: Option<Result<Vec<Revision>, Error>>,
        selected: Option<u64>,
    },
    Drain {
        node: String,
        plan: Option<Result<DrainPlan, Error>>,
        options: DrainOptions,
    },
    /// A value of a config map or a secret.
    Key {
        object: ObjectRef,
        key: Entity<InputState>,
        value: Entity<TextareaState>,
        /// Whether the key exists, so its name stays.
        is_known: bool,
    },
    /// The objects of a manifest.
    Apply {
        objects: Vec<Object>,
        is_forced: bool,
    },
}

/// The values that a question read from the cluster.
pub enum Answer {
    Revisions(Result<Vec<Revision>, Error>),
    Plan(Result<DrainPlan, Error>),
}

impl Question {
    pub fn scale(object: ObjectRef, current: u32, window: &mut Window, cx: &mut App) -> Self {
        Self::Scale {
            object,
            current,
            replicas: cx.new(|cx| InputState::new(window, cx).default_value(current.to_string())),
        }
    }

    pub fn roll_back(object: ObjectRef) -> Self {
        Self::RollBack {
            object,
            revisions: None,
            selected: None,
        }
    }

    pub fn drain(node: &str) -> Self {
        Self::Drain {
            node: node.to_owned(),
            plan: None,
            options: DrainOptions::default(),
        }
    }

    /// Asks for a value. `known` contains the key and the present value.
    pub fn key(
        object: ObjectRef,
        known: Option<(String, String)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let is_known = known.is_some();
        let (key, value) = known.unwrap_or_default();
        Self::Key {
            object,
            key: cx.new(|cx| InputState::new(window, cx).default_value(key)),
            value: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 10)
                    .default_value(value)
            }),
            is_known,
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            Self::Ready(proposal) => proposal.title.clone(),
            Self::Scale { object, .. } => {
                format!("Change the number of pods of {}", object.name())
            }
            Self::RollBack { object, .. } => format!("Roll back {}", object.name()),
            Self::Drain { node, .. } => format!("Drain {node}?"),
            Self::Key { object, .. } => format!("Set a value of {}", object.name()),
            Self::Apply { .. } => "Apply the objects?".to_owned(),
        }
    }

    pub(super) fn button(&self) -> &str {
        match self {
            Self::Ready(proposal) => &proposal.button,
            Self::Scale { .. } => "Scale",
            Self::RollBack { .. } => "Roll back",
            Self::Drain { .. } => "Drain",
            Self::Key { .. } => "Set the value",
            Self::Apply { .. } => "Apply",
        }
    }

    pub(super) fn inputs(&self) -> Vec<Entity<InputState>> {
        match self {
            Self::Scale { replicas, .. } => vec![replicas.clone()],
            Self::Key { key, .. } => vec![key.clone()],
            _ => Vec::new(),
        }
    }

    pub(super) fn text(&self) -> Option<Entity<TextareaState>> {
        match self {
            Self::Key { value, .. } => Some(value.clone()),
            _ => None,
        }
    }

    pub(super) fn first_field(&self, cx: &App) -> Option<FocusHandle> {
        match self {
            Self::Scale { replicas, .. } => Some(replicas.focus_handle(cx)),
            Self::Key {
                value,
                is_known: true,
                ..
            } => Some(value.focus_handle(cx)),
            Self::Key { key, .. } => Some(key.focus_handle(cx)),
            _ => None,
        }
    }

    /// Returns whether the change is dangerous before the app knows its details. The
    /// dialog selects the first focus before a drain has its list of pods.
    pub(super) fn is_dangerous(&self) -> bool {
        matches!(self, Self::Drain { .. })
    }

    /// Returns whether the user can type more, so a check should wait.
    pub(super) fn is_typing(&self, _: &App) -> bool {
        matches!(self, Self::Scale { .. } | Self::Key { .. })
    }

    /// Returns the work that reads the values of the question.
    pub(super) fn load(
        &self,
        api: Arc<dyn Api>,
    ) -> Option<Box<dyn FnOnce() -> Answer + Send + 'static>> {
        match self {
            Self::RollBack { object, .. } => {
                let object = object.clone();
                Some(Box::new(move || {
                    Answer::Revisions(api.revisions(&object, &Control::default()))
                }))
            }
            Self::Drain { node, .. } => {
                let node = node.clone();
                Some(Box::new(move || {
                    Answer::Plan(api.pods_to_drain(&node, &Control::default()))
                }))
            }
            _ => None,
        }
    }

    pub(super) fn receive(&mut self, answer: Answer) {
        match (self, answer) {
            (
                Self::RollBack {
                    revisions,
                    selected,
                    ..
                },
                Answer::Revisions(result),
            ) => {
                if let Ok(known) = &result {
                    // The newest earlier revision is the usual choice.
                    let earlier = known.iter().filter(|revision| !revision.is_current);
                    *selected = earlier.map(|revision| revision.number).max();
                }
                *revisions = Some(result);
            }
            (Self::Drain { plan, .. }, Answer::Plan(result)) => *plan = Some(result),
            _ => {}
        }
    }

    /// Forgets the answers that belong to an earlier state of the cluster. Returns whether
    /// the question needs new values. The user agrees to the losses of a drain only for the
    /// pods on the screen.
    pub(super) fn forget(&mut self) -> bool {
        let Self::Drain { plan, options, .. } = self else {
            return false;
        };
        *plan = None;
        *options = DrainOptions::default();
        true
    }

    /// Takes over the present number of pods from the effect of the change. Returns whether
    /// the number is another one.
    pub(super) fn follow<'a>(&mut self, mut effect: impl Iterator<Item = &'a Changed>) -> bool {
        let Self::Scale { current, .. } = self else {
            return false;
        };
        let Some(before) = effect.next().and_then(|changed| changed.before.as_ref()) else {
            return false;
        };
        // The API server leaves out the field for zero pods.
        let present = before.json()["spec"]["replicas"].as_u64().unwrap_or(0);
        let present = u32::try_from(present).unwrap_or(u32::MAX);
        mem::replace(current, present) != present
    }

    /// Creates the change from the answers. Returns `None` while an answer is missing.
    pub(super) fn proposal(&self, proposals: &Proposals<'_>, cx: &App) -> Option<Proposal> {
        match self {
            Self::Ready(proposal) => Some((**proposal).clone()),
            Self::Scale {
                object,
                current,
                replicas,
            } => {
                let replicas = replicas.read(cx).value().trim().parse().ok()?;
                (replicas != *current && replicas <= MOST_PODS)
                    .then(|| proposals.scale(object, *current, replicas))
            }
            Self::RollBack {
                object, selected, ..
            } => Some(proposals.roll_back(object, (*selected)?)),
            Self::Drain { plan, options, .. } => {
                let plan = plan.as_ref()?.as_ref().ok()?;
                Some(proposals.drain(plan, options.clone()))
            }
            Self::Key {
                object, key, value, ..
            } => {
                let key = key.read(cx).value();
                let key = key.trim();
                is_key(key).then(|| proposals.set_key(object, key, &value.read(cx).value()))
            }
            Self::Apply { objects, is_forced } => {
                Some(proposals.apply(objects.clone(), *is_forced))
            }
        }
    }

    /// Returns whether the user agreed to every loss.
    pub(super) fn is_complete(&self) -> bool {
        match self {
            Self::Drain {
                plan: Some(Ok(plan)),
                options,
                ..
            } => plan.pods.iter().all(|pod| {
                (options.deletes_local_data || !pod.has_local_data)
                    && (options.deletes_unmanaged || !pod.is_unmanaged)
            }),
            _ => true,
        }
    }
}

/// Returns whether Kubernetes accepts a name of a value.
fn is_key(key: &str) -> bool {
    let is_valid = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
    !key.is_empty() && key.len() <= 253 && key.chars().all(is_valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_has_only_simple_characters() {
        assert!(is_key("features.yaml"));
        assert!(!is_key("a b"));
        assert!(!is_key(""));
    }
}
