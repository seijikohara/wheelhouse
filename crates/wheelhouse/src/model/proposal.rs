//! The changes that a user can review before the app performs them.

use wheelhouse_core::{
    Change, ChartLocation, Content, DrainOptions, DrainPlan, Error, HELM_STOP_TIME, Object,
    ObjectRef, Propagation, Release, ReleaseStore, ReviewedUpgrade,
};
use wheelhouse_insight::{self as insight, Operation, RelationKind};

use super::{
    ClusterModel, KindId,
    diff::Document,
    kinds::{has_contents, to_insight},
    release::documents,
};
use crate::format;

/// The number of names in a text about several objects.
const NAMES: usize = 4;

/// The start of a sentence about an object whose users are not known.
const UNKNOWN_USERS: &str = "Wheelhouse cannot read all pods at the moment,";

/// The work of a proposal.
#[derive(Clone, Debug)]
pub enum Work {
    Changes(Vec<Change>),
    Drain {
        plan: Box<DrainPlan>,
        options: DrainOptions,
    },
    RollBackRelease(Box<Release>),
    UninstallRelease(Box<Release>),
    UpgradeRelease {
        reviewed: Box<ReviewedUpgrade>,
        /// The values and the objects before and after the upgrade.
        documents: Vec<Document>,
    },
}

/// A command of Helm that changes a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelmCommand {
    Upgrade,
    RollBack,
    Uninstall,
}

/// A change by the program `helm`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelmChange {
    pub command: HelmCommand,
    /// The name of the release.
    pub release: String,
}

impl HelmChange {
    /// Returns whether Helm stores the state of the release after a stop. The other commands
    /// do not handle the signal, so they end at once.
    pub fn stores_state(&self) -> bool {
        self.command == HelmCommand::Upgrade
    }

    /// Describes the running change for a sentence that starts with "Helm still".
    pub fn activity(&self) -> &'static str {
        match self.command {
            HelmCommand::Upgrade => "upgrades",
            HelmCommand::RollBack => "rolls back",
            HelmCommand::Uninstall => "removes",
        }
    }

    /// Explains the state of the release after a stop, and the next step.
    pub fn result_of_stop(&self) -> String {
        let release = &self.release;
        match self.command {
            HelmCommand::Upgrade => format!(
                "Helm has at most {} seconds to store the state of the release {release}. The \
                 release then has the state failed, and can contain a part of the change.",
                HELM_STOP_TIME.as_secs()
            ),
            HelmCommand::RollBack | HelmCommand::Uninstall => {
                format!("After a stop, {}.", self.unfinished())
            }
        }
    }

    /// Explains what happens if the sign-in ends during the change. The text has no period at
    /// its end.
    pub fn result_of_sign_in_end(&self) -> String {
        let noun = self.noun();
        format!(
            "Helm cannot renew the sign-in during the {noun}. If the {noun} takes longer, it \
             fails, and {}",
            self.unfinished()
        )
    }

    /// Returns the word for the change in a sentence.
    pub fn noun(&self) -> &'static str {
        match self.command {
            HelmCommand::Upgrade => "upgrade",
            HelmCommand::RollBack => "rollback",
            HelmCommand::Uninstall => "removal",
        }
    }

    /// Describes the release after a change whose state Helm did not store, and the next step.
    fn unfinished(&self) -> String {
        let release = &self.release;
        match self.command {
            HelmCommand::Upgrade => format!(
                "the release {release} can keep the state pending-upgrade and a part of the \
                 change. Helm then refuses another upgrade until a rollback succeeds"
            ),
            HelmCommand::RollBack => format!(
                "the release {release} can keep the state pending-rollback and a part of the \
                 change. Helm then refuses an upgrade until another rollback succeeds"
            ),
            HelmCommand::Uninstall => format!(
                "the release {release} can keep the state uninstalling and a part of its \
                 objects. To delete the rest, uninstall the release again"
            ),
        }
    }
}

impl Work {
    /// Returns the change if the program `helm` performs it.
    pub fn helm_change(&self) -> Option<HelmChange> {
        let (command, release) = match self {
            Self::Changes(_) | Self::Drain { .. } => return None,
            Self::UpgradeRelease { reviewed, .. } => {
                (HelmCommand::Upgrade, &reviewed.after.release)
            }
            Self::RollBackRelease(release) => (HelmCommand::RollBack, &**release),
            Self::UninstallRelease(release) => (HelmCommand::Uninstall, &**release),
        };
        Some(HelmChange {
            command,
            release: release.name.clone(),
        })
    }
}

/// How the user can return to the earlier state.
#[derive(Clone, Debug, Default)]
pub enum Undo {
    #[default]
    Impossible,
    /// Another change has the opposite effect.
    Opposite(Box<Proposal>),
    /// The app restores the content before the change.
    Restore,
    /// The user can create the deleted objects again. They start without their state.
    CreateAgain,
}

/// A change with its explanation.
#[derive(Clone, Debug)]
pub struct Proposal {
    /// The question, such as "Restart web?".
    pub title: String,
    /// The verb on the button.
    pub button: String,
    /// What happens, and what the user loses.
    pub explanation: String,
    /// The commands that have the same effect.
    pub commands: Vec<String>,
    pub work: Work,
    /// Whether the change can stop a program, or lose data.
    pub is_dangerous: bool,
    /// The name that the user must type.
    pub name: Option<String>,
    /// Whether the content before and after the change helps the user.
    pub has_diff: bool,
    /// The message after the change, such as "Restarted web".
    pub done: String,
    pub undo: Undo,
}

impl Proposal {
    fn new(title: String, button: &str, explanation: String, work: Work, done: String) -> Self {
        Self {
            title,
            button: button.to_owned(),
            explanation,
            commands: Vec::new(),
            work,
            is_dangerous: false,
            name: None,
            has_diff: false,
            done,
            undo: Undo::default(),
        }
    }

    fn change(
        title: String,
        button: &str,
        explanation: String,
        change: Change,
        done: String,
    ) -> Self {
        Self::new(
            title,
            button,
            explanation,
            Work::Changes(vec![change]),
            done,
        )
    }
}

impl Proposal {
    /// Returns the proposal for the changes at some positions. The cluster performed the
    /// others already.
    pub fn remaining(&self, left: &[usize]) -> Self {
        let Work::Changes(all) = &self.work else {
            return self.clone();
        };
        if left.len() == all.len() {
            return self.clone();
        }
        let changes: Vec<Change> = left
            .iter()
            .filter_map(|index| all.get(*index).cloned())
            .collect();
        let commands = if self.commands.len() == all.len() {
            let commands = left.iter().filter_map(|index| self.commands.get(*index));
            commands.cloned().collect()
        } else {
            self.commands.clone()
        };
        let names: Vec<String> = changes.iter().map(target).collect();
        let title = match names.as_slice() {
            [name] => format!("{} {name}?", self.button),
            _ => format!("{} the other {} objects?", self.button, names.len()),
        };
        Self {
            title,
            explanation: format!("These objects did not change: {}.", enumerate(&names)),
            commands,
            work: Work::Changes(changes),
            ..self.clone()
        }
    }

    /// Returns the number of the changes.
    pub fn count(&self) -> usize {
        match &self.work {
            Work::Changes(changes) => changes.len(),
            Work::Drain { .. }
            | Work::RollBackRelease(_)
            | Work::UninstallRelease(_)
            | Work::UpgradeRelease { .. } => 1,
        }
    }

    /// Returns the object that the change at a position deletes.
    pub fn deletion(&self, index: usize) -> Option<&ObjectRef> {
        let Work::Changes(changes) = &self.work else {
            return None;
        };
        match changes.get(index) {
            Some(Change::Delete { object, .. }) => Some(object),
            _ => None,
        }
    }

    /// Returns the name of the object that the change at a position affects.
    pub fn target(&self, index: usize) -> String {
        match &self.work {
            Work::Changes(changes) => changes.get(index).map(target).unwrap_or_default(),
            Work::Drain { plan, .. } => plan.node().to_owned(),
            Work::RollBackRelease(release) | Work::UninstallRelease(release) => {
                release.name.clone()
            }
            Work::UpgradeRelease { reviewed, .. } => reviewed.after.release.name.clone(),
        }
    }
}

/// Returns the name of the object that a change affects.
fn target(change: &Change) -> String {
    match change {
        Change::Apply { objects, .. } => format::count(objects.len(), "object"),
        Change::SetSchedulable { node, .. } => node.clone(),
        Change::Edit { object, .. }
        | Change::Delete { object, .. }
        | Change::Undo { object, .. }
        | Change::Scale { object, .. }
        | Change::SetSuspended { object, .. }
        | Change::SetKey { object, .. }
        | Change::RemoveKey { object, .. }
        | Change::Restart(object)
        | Change::Trigger(object)
        | Change::Rerun(object) => object.name().to_owned(),
    }
}

/// Returns the first names, and the number of the others.
fn enumerate(names: &[impl AsRef<str>]) -> String {
    let first: Vec<&str> = names.iter().take(NAMES).map(AsRef::as_ref).collect();
    match names.len().saturating_sub(NAMES) {
        0 => first.join(", "),
        more => format!("{} and {more} more", first.join(", ")),
    }
}

/// Creates the proposals for a context with the texts that fit its objects.
pub struct Proposals<'a> {
    model: &'a ClusterModel,
}

impl<'a> Proposals<'a> {
    pub fn new(model: &'a ClusterModel) -> Self {
        Self { model }
    }

    fn command(&self, operation: &Operation) -> String {
        let context = &self.model.context().name;
        operation.command(Some(context)).to_string()
    }

    /// Returns the number of the pods that belong to an object, or `None` if the app does
    /// not know all of them.
    fn pod_count(&self, object: &ObjectRef) -> Option<usize> {
        // These types own their pods through other objects.
        let between = match object.resource.kind.as_str() {
            "Deployment" => Some(("apps", "ReplicaSet")),
            "CronJob" => Some(("batch", "Job")),
            _ => None,
        };
        let mut types = between.into_iter().chain([("", "Pod")]);
        if !types.all(|(group, kind)| self.model.knows_all(&KindId::new(group, kind))) {
            return None;
        }
        let relations = self.model.insight().relations();
        let owned = |owner: &insight::ObjectRef| {
            let owner = owner.clone();
            relations
                .iter()
                .filter(move |relation| {
                    relation.kind == RelationKind::Owns && relation.from == owner
                })
                .map(|relation| relation.to.clone())
        };
        let children = owned(&to_insight(object));
        let counts = children.map(|child| match child.kind.as_str() {
            "Pod" => 1,
            _ => owned(&child).filter(|child| child.kind == "Pod").count(),
        });
        Some(counts.sum())
    }

    /// Replaces the pods of a workload.
    pub fn restart(&self, object: &ObjectRef) -> Proposal {
        let name = object.name();
        let pods = self.pod_count(object);
        let pods = pods.map_or("all pods".to_owned(), |count| format::count(count, "pod"));
        Proposal {
            commands: vec![self.command(&Operation::Restart(to_insight(object)))],
            ..Proposal::change(
                format!("Restart {name}?"),
                "Restart",
                format!(
                    "Kubernetes replaces {pods} one after another. The new pods read their \
                     settings again. The program version stays the same."
                ),
                Change::Restart(object.clone()),
                format!("Restarting {name}"),
            )
        }
    }

    /// Changes the number of pods. `current` is the present number.
    pub fn scale(&self, object: &ObjectRef, current: u32, replicas: u32) -> Proposal {
        let name = object.name();
        let numbers = |from: u32, to: u32| {
            let pods = format::count(to as usize, "pod");
            if to == 0 {
                format!("Kubernetes stops all pods of {name}. Nothing answers its requests then.")
            } else if to > from {
                let new = format::count((to - from) as usize, "pod");
                format!("{name} then has {pods}. Kubernetes starts {new}.")
            } else {
                let old = format::count((from - to) as usize, "pod");
                format!("{name} then has {pods}. Kubernetes stops {old}.")
            }
        };
        let propose = |from: u32, to: u32| Proposal {
            commands: vec![self.command(&Operation::Scale {
                object: to_insight(object),
                replicas: to,
            })],
            is_dangerous: to == 0,
            ..Proposal::change(
                format!("Change the number of pods of {name}"),
                "Scale",
                numbers(from, to),
                Change::Scale {
                    object: object.clone(),
                    replicas: to,
                },
                format!("{name} has {} now", format::count(to as usize, "pod")),
            )
        };
        Proposal {
            undo: Undo::Opposite(Box::new(propose(replicas, current))),
            ..propose(current, replicas)
        }
    }

    /// Returns a workload to an earlier revision.
    pub fn roll_back(&self, object: &ObjectRef, revision: u64) -> Proposal {
        let name = object.name();
        Proposal {
            commands: vec![self.command(&Operation::Undo {
                object: to_insight(object),
                revision: Some(revision),
            })],
            has_diff: true,
            undo: Undo::Restore,
            ..Proposal::change(
                format!("Roll back {name}"),
                "Roll back",
                format!(
                    "Kubernetes replaces the pods of {name} one after another with the pods of \
                     revision {revision}. The number of pods stays the same."
                ),
                Change::Undo {
                    object: object.clone(),
                    revision,
                },
                format!("{name} returns to revision {revision}"),
            )
        }
    }

    /// Opens or closes a node for new pods.
    pub fn set_schedulable(&self, node: &str, is_schedulable: bool) -> Proposal {
        let propose = |is_schedulable: bool| {
            let node = node.to_owned();
            let change = Change::SetSchedulable {
                node: node.clone(),
                is_schedulable,
            };
            let (operation, proposal) = if is_schedulable {
                (
                    Operation::Uncordon { node: node.clone() },
                    Proposal::change(
                        format!("Open {node} for new pods?"),
                        "Uncordon",
                        format!("Kubernetes can start new pods on {node} again."),
                        change,
                        format!("{node} accepts new pods"),
                    ),
                )
            } else {
                (
                    Operation::Cordon { node: node.clone() },
                    Proposal::change(
                        format!("Close {node} for new pods?"),
                        "Cordon",
                        format!(
                            "Kubernetes starts no new pods on {node}. The present pods \
                             continue to run."
                        ),
                        change,
                        format!("{node} accepts no new pods"),
                    ),
                )
            };
            Proposal {
                commands: vec![self.command(&operation)],
                ..proposal
            }
        };
        Proposal {
            undo: Undo::Opposite(Box::new(propose(!is_schedulable))),
            ..propose(is_schedulable)
        }
    }

    /// Moves the pods of a node to other nodes.
    pub fn drain(&self, plan: &DrainPlan, options: DrainOptions) -> Proposal {
        let node = plan.node();
        let opposite = self.set_schedulable(node, true);
        Proposal {
            commands: vec![self.command(&Operation::Drain {
                node: node.to_owned(),
                delete_empty_dir_data: options.deletes_local_data,
                force: options.deletes_unmanaged,
                grace_period_seconds: options.grace_seconds,
            })],
            is_dangerous: true,
            undo: Undo::Opposite(Box::new(opposite)),
            ..Proposal::new(
                format!("Drain {node}?"),
                "Drain",
                format!(
                    "Kubernetes closes {node} for new pods, and stops {}. The workloads start \
                     them again on other nodes. The pods of DaemonSets stay.",
                    format::count(plan.pods.len(), "pod")
                ),
                Work::Drain {
                    plan: Box::new(plan.clone()),
                    options,
                },
                format!("{node} is empty"),
            )
        }
    }

    /// Pauses or continues a cron job.
    pub fn set_suspended(&self, object: &ObjectRef, is_suspended: bool) -> Proposal {
        let name = object.name();
        let propose = |is_suspended: bool| {
            let (title, button, explanation, done) = if is_suspended {
                (
                    format!("Pause {name}?"),
                    "Pause",
                    format!("{name} starts no new jobs. A job that runs now continues."),
                    format!("Paused {name}"),
                )
            } else {
                (
                    format!("Continue {name}?"),
                    "Continue",
                    format!("{name} starts jobs again at the times of its schedule."),
                    format!("{name} follows its schedule again"),
                )
            };
            let change = Change::SetSuspended {
                object: object.clone(),
                is_suspended,
            };
            Proposal {
                commands: vec![self.command(&Operation::Suspend {
                    cron_job: to_insight(object),
                    suspend: is_suspended,
                })],
                ..Proposal::change(title, button, explanation, change, done)
            }
        };
        Proposal {
            undo: Undo::Opposite(Box::new(propose(!is_suspended))),
            ..propose(is_suspended)
        }
    }

    /// Starts a job of a cron job now.
    pub fn trigger(&self, object: &ObjectRef) -> Proposal {
        let name = object.name();
        Proposal {
            commands: vec![self.command(&Operation::RunNow {
                cron_job: to_insight(object),
                job: format!("{name}-manual"),
            })],
            ..Proposal::change(
                format!("Run {name} now?"),
                "Run now",
                format!(
                    "Kubernetes starts one job of {name}. The schedule stays the same, so \
                     the job can run at the same time as a planned one."
                ),
                Change::Trigger(object.clone()),
                format!("Started a job of {name}"),
            )
        }
    }

    /// Starts a copy of a job.
    pub fn rerun(&self, object: &ObjectRef) -> Proposal {
        let name = object.name();
        Proposal::change(
            format!("Run {name} again?"),
            "Run again",
            format!(
                "Kubernetes starts a copy of {name} with a new name. The original job and its \
                 log stay. kubectl has no command for a copy of a job."
            ),
            Change::Rerun(object.clone()),
            format!("Started a copy of {name}"),
        )
    }

    /// Sets a value of a config map or a secret.
    pub fn set_key(&self, object: &ObjectRef, key: &str, value: &str) -> Proposal {
        let name = object.name();
        Proposal {
            commands: vec![self.command(&Operation::SetKey {
                object: to_insight(object),
                key: key.to_owned(),
                value: value.to_owned(),
            })],
            has_diff: true,
            undo: Undo::Restore,
            ..Proposal::change(
                format!("Set {key} of {name}"),
                "Set the value",
                self.settings_text(object),
                Change::SetKey {
                    object: object.clone(),
                    key: key.to_owned(),
                    value: Content::from(value.as_bytes().to_vec()),
                },
                format!("Set {key} of {name}"),
            )
        }
    }

    /// Removes a value of a config map or a secret.
    pub fn remove_key(&self, object: &ObjectRef, key: &str) -> Proposal {
        let name = object.name();
        Proposal {
            commands: vec![self.command(&Operation::RemoveKey {
                object: to_insight(object),
                key: key.to_owned(),
            })],
            is_dangerous: true,
            has_diff: true,
            undo: Undo::Restore,
            ..Proposal::change(
                format!("Remove {key} from {name}?"),
                "Remove",
                format!(
                    "{} A program that needs the value does not start without it.",
                    self.settings_text(object)
                ),
                Change::RemoveKey {
                    object: object.clone(),
                    key: key.to_owned(),
                },
                format!("Removed {key} from {name}"),
            )
        }
    }

    /// Explains when the programs see a new value.
    fn settings_text(&self, object: &ObjectRef) -> String {
        match self.user_count(object) {
            None => format!("{UNKNOWN_USERS} so a pod can use this object."),
            Some(0) => "No pod in the selected namespaces uses this object.".to_owned(),
            Some(count) => format!(
                "{} the object. Files in a pod change after about a minute, but environment \
                 variables change only after a restart.",
                uses(count)
            ),
        }
    }

    /// Returns the number of the pods that need an object, or `None` if the app does not
    /// know all pods.
    fn user_count(&self, object: &ObjectRef) -> Option<usize> {
        let this = to_insight(object);
        let relations = self.model.insight().relations().iter();
        let users = relations.filter(|relation| {
            relation.to == this
                && relation.kind == RelationKind::Uses
                && relation.from.kind == "Pod"
        });
        let is_known = self.model.knows_all(&KindId::new("", "Pod"));
        is_known.then(|| users.count())
    }

    /// Changes an object as the user edited its YAML.
    pub fn edit(&self, object: &ObjectRef, original: Object, edited: Object) -> Proposal {
        let name = object.name();
        Proposal {
            commands: vec![self.command(&Operation::Apply {
                file: Some(format!("{name}.yaml")),
                force_conflicts: false,
            })],
            has_diff: true,
            undo: Undo::Restore,
            ..Proposal::change(
                format!("Change {name}?"),
                "Apply",
                "The cluster checked the text. Only the fields that you edited change.".to_owned(),
                Change::Edit {
                    object: object.clone(),
                    original,
                    edited,
                },
                format!("Changed {name}"),
            )
        }
    }

    /// Creates or changes the objects of a manifest.
    pub fn apply(&self, objects: Vec<Object>, is_forced: bool) -> Proposal {
        self.manifest(objects, is_forced, false)
    }

    /// Creates deleted objects again. Their earlier owners can be deleted, too.
    pub fn create_again(&self, objects: Vec<Object>, is_forced: bool) -> Proposal {
        self.manifest(objects, is_forced, true)
    }

    fn manifest(&self, objects: Vec<Object>, is_forced: bool, replaces_deleted: bool) -> Proposal {
        let count = format::count(objects.len(), "object");
        let explanation = if is_forced {
            "The change also takes over the fields that other programs manage. A program that \
             manages a field can change it back."
        } else {
            "The cluster checked the text. New objects appear, and known objects change."
        };
        Proposal {
            commands: vec![self.command(&Operation::Apply {
                file: Some("objects.yaml".to_owned()),
                force_conflicts: is_forced,
            })],
            is_dangerous: is_forced,
            has_diff: true,
            undo: Undo::Restore,
            ..Proposal::change(
                format!("Apply {count}?"),
                "Apply",
                explanation.to_owned(),
                Change::Apply {
                    objects,
                    is_forced,
                    replaces_deleted,
                },
                format!("Applied {count}"),
            )
        }
    }

    /// Deletes objects of one type.
    pub fn delete(&self, objects: &[ObjectRef]) -> Proposal {
        let kind = objects
            .first()
            .map_or("object", |object| object.resource.kind.as_str());
        let (title, done, explanation) = match objects {
            [object] => (
                format!("Delete the {kind} {}?", object.name()),
                format!("Deleted {}", object.name()),
                self.deletion_text(object),
            ),
            _ => {
                let count = format::count(objects.len(), kind);
                let names: Vec<&str> = objects.iter().map(ObjectRef::name).collect();
                (
                    format!("Delete {count}?"),
                    format!("Deleted {count}"),
                    format!("Kubernetes deletes {}.", enumerate(&names)),
                )
            }
        };
        let name = match objects {
            [object] if has_contents(&object.resource) => Some(object.name().to_owned()),
            _ => None,
        };
        let commands = objects.iter().map(|object| {
            self.command(&Operation::Delete {
                object: to_insight(object),
                propagation: insight::Propagation::Background,
                grace_period_seconds: None,
            })
        });
        let changes = objects.iter().map(|object| Change::Delete {
            object: object.clone(),
            propagation: Propagation::Background,
            grace_seconds: None,
        });
        Proposal {
            commands: commands.collect(),
            is_dangerous: true,
            undo: Undo::CreateAgain,
            name,
            ..Proposal::new(
                title,
                "Delete",
                format!(
                    "{explanation} You cannot undo the deletion. You can only create {} again \
                     from the YAML.",
                    if objects.len() == 1 {
                        "the object"
                    } else {
                        "the objects"
                    }
                ),
                Work::Changes(changes.collect()),
                done,
            )
        }
    }

    /// Explains what an application loses with an object.
    fn deletion_text(&self, object: &ObjectRef) -> String {
        let name = object.name();
        let id = KindId::of(&object.resource);
        match (id.group.as_str(), id.kind.as_str()) {
            ("", "Pod") => {
                let Some(pod) = self.model.object(&id, &object.key) else {
                    return "Only a pod of a workload gets a new pod in its place.".to_owned();
                };
                match pod.owners().first() {
                    Some(owner) => format!(
                        "The {} {} starts a new pod in its place.",
                        owner.kind, owner.name
                    ),
                    None => "No other object starts the pod again.".to_owned(),
                }
            }
            ("apps" | "batch", _) => match self.pod_count(object) {
                None => format!("Kubernetes also stops the pods of {name}."),
                Some(0) => format!("{name} has no pods at the moment."),
                Some(count) => format!(
                    "Kubernetes also stops {} of {name}.",
                    format::count(count, "pod")
                ),
            },
            ("", "Service") => {
                format!("Programs then cannot find {name} by its name.")
            }
            ("networking.k8s.io", "Ingress") => {
                "Requests from outside of the cluster do not arrive after that.".to_owned()
            }
            ("", "ConfigMap" | "Secret") => match self.user_count(object) {
                None => format!(
                    "{UNKNOWN_USERS} so a pod can use {name}. A new pod cannot start without it."
                ),
                Some(0) => "No pod in the selected namespaces uses it.".to_owned(),
                Some(count) => format!("{} it. A new pod cannot start without it.", uses(count)),
            },
            ("", "PersistentVolumeClaim") => {
                "The cluster can also delete the data of the volume. The storage class \
                 decides it."
                    .to_owned()
            }
            ("", "Namespace") => format!(
                "Kubernetes deletes everything in {name}: the pods, the settings, the secrets, \
                 and the stored data."
            ),
            ("apiextensions.k8s.io", "CustomResourceDefinition") => {
                "Kubernetes also deletes all objects of this type in every namespace.".to_owned()
            }
            ("", "Node") => {
                "The node leaves the cluster. The machine itself continues to run.".to_owned()
            }
            _ => format!("Kubernetes removes {name} from the cluster."),
        }
    }

    fn helm_release<'b>(&'b self, release: &'b Release) -> insight::HelmRelease<'b> {
        insight::HelmRelease {
            context: &self.model.context().name,
            namespace: &release.namespace,
            name: &release.name,
            // The command stays short for the default of Helm.
            driver: (release.store != ReleaseStore::default()).then(|| release.store.driver()),
        }
    }

    /// Returns a Helm release to an earlier revision.
    pub fn roll_back_release(&self, release: &Release) -> Proposal {
        let (name, revision) = (&release.name, release.revision);
        let command = insight::Command::roll_back_release(&self.helm_release(release), revision);
        Proposal {
            commands: vec![command.to_string()],
            is_dangerous: true,
            ..Proposal::new(
                format!("Roll back {name}?"),
                "Roll back",
                format!(
                    "Helm installs the objects of revision {revision} again, and creates a new \
                     revision. Changes that Helm did not make can disappear."
                ),
                Work::RollBackRelease(Box::new(release.clone())),
                format!("{name} returned to revision {revision}"),
            )
        }
    }

    /// Changes the chart and the values of a Helm release.
    ///
    /// # Errors
    ///
    /// Returns an error if a manifest of the release is not valid YAML.
    pub fn upgrade_release(&self, reviewed: &ReviewedUpgrade) -> Result<Proposal, Error> {
        let (before, after) = (&reviewed.before.release, &reviewed.after.release);
        let name = &after.name;
        let location = &reviewed.upgrade.location;
        let place = location.to_string();
        let version = Some(&*after.chart_version);
        let (repository, chart, version) = match location {
            ChartLocation::Repository(address) => (Some(&**address), &*before.chart, version),
            ChartLocation::Registry(_) => (None, &*place, version),
            ChartLocation::Folder(_) => (None, &*place, None),
        };
        let chart = insight::HelmChart {
            repository,
            chart,
            version,
        };
        let command = insight::Command::upgrade_release(&self.helm_release(after), &chart);
        let title = |release: &Release| format!("{} {}", release.chart, release.chart_version);
        let (old, new) = (title(before), title(after));
        let effect = if old == new {
            format!("Helm installs {new} again")
        } else {
            format!("Helm replaces {old} with {new}")
        };
        let hooks = match reviewed.hooks.as_slice() {
            [] => String::new(),
            hooks => format!(
                " Helm also runs the hooks of the chart: {}.",
                enumerate(hooks)
            ),
        };
        Ok(Proposal {
            commands: vec![command.to_string()],
            is_dangerous: true,
            ..Proposal::new(
                format!("Upgrade {name}?"),
                "Upgrade",
                format!(
                    "{effect}, and creates revision {}. Changes that Helm did not make can \
                     disappear.{hooks}",
                    after.revision
                ),
                Work::UpgradeRelease {
                    reviewed: Box::new(reviewed.clone()),
                    documents: documents(&reviewed.before, &reviewed.after)?,
                },
                format!("Upgraded {name} to {}", after.chart_version),
            )
        })
    }

    /// Removes a Helm release with its objects.
    pub fn uninstall_release(&self, release: &Release) -> Proposal {
        let name = &release.name;
        let command = insight::Command::uninstall_release(&self.helm_release(release));
        Proposal {
            commands: vec![command.to_string()],
            is_dangerous: true,
            ..Proposal::new(
                format!("Uninstall {name}?"),
                "Uninstall",
                format!(
                    "Helm deletes all objects of {name} and its history. You cannot undo the \
                     deletion."
                ),
                Work::UninstallRelease(Box::new(release.clone())),
                format!("Uninstalled {name}"),
            )
        }
    }

    /// Returns to the content before a change.
    pub fn restore(&self, object: &ObjectRef, before: &Object, after: &Object) -> Option<Proposal> {
        let edited = reverted(before, after)?;
        let name = object.name();
        Some(Proposal {
            title: format!("Undo the change of {name}?"),
            button: "Undo".to_owned(),
            explanation: "The fields that changed get their earlier values. Later changes of \
                          other fields stay."
                .to_owned(),
            done: format!("{name} has its earlier content"),
            undo: Undo::Impossible,
            ..self.edit(object, after.clone(), edited)
        })
    }
}

fn uses(count: usize) -> String {
    let verb = if count == 1 { "uses" } else { "use" };
    format!("{} {verb}", format::count(count, "pod"))
}

/// Returns whether the undo of a change would have no effect.
pub fn has_same_content(before: &Object, after: &Object) -> bool {
    reverted(before, after).is_some_and(|reverted| reverted == *after)
}

/// Returns the newer object with the content of the older one. The parts that the
/// cluster writes stay as they are.
fn reverted(before: &Object, after: &Object) -> Option<Object> {
    let mut json = after.json().clone();
    let fields = json.as_object_mut()?;
    let old = before.json().as_object()?;
    fields.retain(|name, _| old.contains_key(name) || matches!(name.as_str(), "status"));
    for (name, value) in old {
        if !matches!(name.as_str(), "status" | "metadata") {
            fields.insert(name.clone(), value.clone());
        }
    }
    let metadata = json.get_mut("metadata")?.as_object_mut()?;
    for name in ["labels", "annotations"] {
        match before.json()["metadata"].get(name) {
            Some(value) => metadata.insert(name.to_owned(), value.clone()),
            None => metadata.remove(name),
        };
    }
    Object::new(json).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_undo_keeps_the_values_of_the_cluster() {
        let object = |version: &str, replicas: u32, ready: u32| {
            Object::new(json!({
                "apiVersion": "apps/v1",
                "kind": "Deployment",
                "metadata": {
                    "name": "web",
                    "resourceVersion": version,
                    "labels": {"tier": version},
                },
                "spec": {"replicas": replicas},
                "status": {"readyReplicas": ready},
            }))
            .unwrap()
        };
        let edited = reverted(&object("1", 3, 3), &object("2", 5, 4)).unwrap();
        assert_eq!(edited.json()["spec"]["replicas"], 3);
        assert_eq!(edited.json()["metadata"]["labels"]["tier"], "1");
        assert_eq!(edited.json()["metadata"]["resourceVersion"], "2");
        assert_eq!(edited.json()["status"]["readyReplicas"], 4);
        assert!(!has_same_content(&object("1", 3, 3), &object("2", 5, 4)));
        // The version and the state are no content.
        let mut later = object("1", 3, 1).json().clone();
        later["metadata"]["resourceVersion"] = "2".into();
        let later = Object::new(later).unwrap();
        assert!(has_same_content(&object("1", 3, 3), &later));
    }
}
