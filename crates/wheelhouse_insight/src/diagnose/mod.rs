//! The explanation of problems.
//!
//! Each module knows one type of object or one type of failure. The texts of the
//! reasons and of the messages come from the source of Kubernetes 1.38, of
//! containerd 2.4, and of older versions with other texts.

mod autoscaler;
mod certificate;
mod deletion;
mod draft;
mod exit;
mod image;
mod job;
mod network;
mod node;
mod pod;
mod probe;
mod scheduling;
mod start;
mod storage;
#[cfg(test)]
mod tests;
mod workload;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::{
    Finding, ObjectRef, Severity, Snapshot,
    object::{self, condition_with, name, namespace},
    similar::closest,
};
use draft::{Draft, DraftId, Drafts};

/// An incident of the past stays interesting for this time.
const RECENT: SignedDuration = SignedDuration::from_hours(1);

/// The time in which a cluster usually repeats an event about a lasting problem.
/// An older event describes a problem that is probably over.
const EVENT_VALIDITY: SignedDuration = SignedDuration::from_mins(10);

/// The length of a message in an explanation. The evidence has the full message.
const MAX_QUOTED_CHARACTERS: usize = 160;

/// Finds the problems of a cluster, and explains them in plain words.
///
/// The most urgent findings are first. One cause gives one finding, although it
/// affects many pods. Normal states, such as an update in progress, a completed
/// Job, and a workload with zero replicas, are not problems.
pub fn diagnose(snapshot: &Snapshot, now: Timestamp) -> Vec<Finding> {
    let mut diagnosis = Diagnosis {
        snapshot,
        now,
        drafts: Drafts::default(),
        serving: serving_workloads(snapshot),
        broken_nodes: HashMap::new(),
        broken_claims: HashMap::new(),
        broken_pods: HashMap::new(),
        names: RefCell::default(),
    };
    // A later step connects its objects to the findings of the earlier steps.
    diagnosis.check_nodes();
    diagnosis.check_claims();
    diagnosis.check_pods();
    diagnosis.check_workloads();
    diagnosis.check_jobs();
    diagnosis.check_cron_jobs();
    diagnosis.check_services();
    diagnosis.check_ingresses();
    diagnosis.check_autoscalers();
    diagnosis.check_certificates();
    diagnosis.check_deletions();
    diagnosis.drafts.finish()
}

type NamesByNamespace<'a> = HashMap<&'a str, Vec<&'a str>>;

/// The state of a diagnosis.
struct Diagnosis<'s, 'a> {
    snapshot: &'s Snapshot<'a>,
    now: Timestamp,
    drafts: Drafts,
    /// The workloads with at least one pod that is ready.
    serving: HashSet<ObjectRef>,
    /// The nodes that cannot run pods, by the name.
    broken_nodes: HashMap<&'a str, DraftId>,
    /// The claims without a volume, by the namespace and the name.
    broken_claims: HashMap<(&'a str, &'a str), DraftId>,
    /// The pods with a finding, by the namespace and the name.
    broken_pods: HashMap<(&'a str, &'a str), DraftId>,
    /// The names of objects by the group and the kind, and then by the namespace. The
    /// search for spelling errors fills the index.
    names: RefCell<HashMap<(&'static str, &'static str), NamesByNamespace<'a>>>,
}

impl<'a> Diagnosis<'_, 'a> {
    /// Returns the time since a point.
    fn since(&self, start: Timestamp) -> SignedDuration {
        self.now.duration_since(start)
    }

    /// Returns whether a point lies further back than a duration. An unknown point
    /// counts as old, because the cluster then has no reason for more patience.
    fn is_older(&self, start: Option<Timestamp>, duration: SignedDuration) -> bool {
        start.is_none_or(|start| self.since(start) > duration)
    }

    /// A problem is critical if no other pod of the workload does the work.
    fn severity(&self, workload: &ObjectRef) -> Severity {
        if self.serving.contains(workload) {
            Severity::Warning
        } else {
            Severity::Critical
        }
    }

    /// Returns a sentence about an existing object whose name looks like a missing
    /// one. The text is empty if no name is similar.
    fn spelling_hint(
        &self,
        group: &'static str,
        kind: &'static str,
        namespace: &str,
        missing: &str,
    ) -> String {
        let mut names = self.names.borrow_mut();
        let names = names.entry((group, kind)).or_insert_with(|| {
            let mut names = NamesByNamespace::new();
            for object in self.snapshot.of_kind(group, kind) {
                names
                    .entry(object::namespace(object))
                    .or_default()
                    .push(name(object));
            }
            names
        });
        let others = names.get(namespace).into_iter().flatten().copied();
        closest(missing, others).map_or(String::new(), |other| {
            format!(" The most likely cause is a spelling error, because `{other}` exists.")
        })
    }

    fn add_pod_draft(&mut self, pod: &'a Value, draft: Draft) {
        let draft = draft.affects(ObjectRef::of(pod));
        let id = self.drafts.add(draft);
        self.broken_pods.insert((namespace(pod), name(pod)), id);
    }
}

fn is_ready(pod: &Value) -> bool {
    condition_with(pod, "Ready", "True").is_some()
}

fn serving_workloads(snapshot: &Snapshot) -> HashSet<ObjectRef> {
    snapshot
        .pods()
        .iter()
        .filter(|pod| is_ready(pod))
        .filter_map(|pod| snapshot.workload_of(pod))
        .collect()
}

/// Shortens a message of the cluster for a sentence.
fn quote(message: &str) -> String {
    let line = message.trim().lines().next().unwrap_or_default();
    let line = line.trim_end_matches('.');
    if line.chars().count() <= MAX_QUOTED_CHARACTERS {
        line.to_owned()
    } else {
        let start: String = line.chars().take(MAX_QUOTED_CHARACTERS).collect();
        format!("{}…", start.trim_end())
    }
}

/// Returns the text between the first two quotation marks after a prefix.
fn quoted_after<'t>(message: &'t str, prefix: &str) -> Option<&'t str> {
    let (_, rest) = message.split_once(prefix)?;
    let (_, rest) = rest.split_once('"')?;
    rest.split_once('"').map(|(quoted, _)| quoted)
}

/// Joins words, such as `a, b, and c`.
fn list<T: AsRef<str>>(words: &[T]) -> String {
    match words {
        [] => String::new(),
        [word] => word.as_ref().to_owned(),
        [first, second] => format!("{} and {}", first.as_ref(), second.as_ref()),
        [start @ .., last] => {
            let start: Vec<&str> = start.iter().map(AsRef::as_ref).collect();
            format!("{}, and {}", start.join(", "), last.as_ref())
        }
    }
}
