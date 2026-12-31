//! Explains, relates, and compares the objects of a Kubernetes cluster.
//!
//! The crate reads objects as JSON, and it never connects to a cluster:
//!
//! 1. Load the kinds in [`DIAGNOSED_KINDS`], and collect the objects with
//!    [`list_items`]. A [`Snapshot`] borrows them.
//! 2. Pass the kinds that loaded without an error in all namespaces to
//!    [`Snapshot::with_complete_kinds`]. Only for these kinds, a finding can say that
//!    an object does not exist.
//! 3. Call [`diagnose()`] for the page of problems. It returns the most urgent
//!    [`Finding`] first. The `key` of a finding stays the same between two calls.
//! 4. Call [`relations`] once for each snapshot, and [`relations_around`] for the
//!    object on the screen.
//! 5. Call [`summarize`] for each visible row of a table, and [`pod_resources`] for
//!    the requests and the limits of a pod.
//! 6. Call [`compare()`] for two objects, such as one before and after an edit.
//! 7. Show [`Operation::command`] before the app changes the cluster, and
//!    [`explain_log`] next to the end of a log.
//!
//! Run the steps 1 to 4 on a background thread after a change of the cluster, at most
//! once in a second. The other functions are fast enough for the main thread.
#![forbid(unsafe_code)]

mod age;
mod command;
mod compare;
mod diagnose;
mod event;
mod finding;
mod ingress;
mod log_clue;
mod object;
mod quantity;
mod relation;
mod resources;
mod selector;
mod similar;
mod snapshot;
mod summary;

pub use age::{age, long_duration, short_duration};
pub use command::{Command, HelmChart, HelmRelease, Operation, Propagation};
pub use compare::{Difference, FieldPath, PathSegment, Side, compare};
pub use diagnose::diagnose;
pub use finding::{Evidence, Finding, LogTarget, Problem, Severity, Step};
pub use log_clue::{LogClue, explain_log};
pub use object::{ObjectRef, list_items};
pub use quantity::{ParseQuantityError, Quantity};
pub use relation::{Relation, RelationKind, Target, relations, relations_around};
pub use resources::{PodResources, pod_resources};
pub use snapshot::{DIAGNOSED_KINDS, Snapshot};
pub use summary::{Health, Summary, summarize};
