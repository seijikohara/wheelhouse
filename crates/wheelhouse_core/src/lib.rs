//! Reads, watches, and changes the objects of Kubernetes clusters.
//!
//! 1. [`ShellEnvironment::read`] finds the variables of the login shell. Call it
//!    once at the start.
//! 2. [`KubeconfigSource::contexts`] lists the contexts of the kubeconfig files.
//! 3. [`Cluster::connect`] signs the user in and connects to one context. The app
//!    keeps one [`Cluster`] for each open context.
//! 4. [`Cluster::watch_table`] and the other streams return an [`Updates`] value at
//!    once. The stream ends its work, its connections, and its threads on drop.
//! 5. [`Collection::apply`] adds the updates of a watch to the objects on the screen.
//! 6. [`Cluster::preview`] shows the effect of a [`Change`], and [`Cluster::perform`]
//!    runs it for the same objects. A protected context refuses every change.
//!
//! All functions with a [`Control`] parameter block the thread until the API server
//! answers, so call them on a background thread. [`Control::cancel`] ends them from
//! another thread. The app can poll a stream on the main thread.
//!
//! ```no_run
//! use futures_util::StreamExt as _;
//! use wheelhouse_core::{
//!     Cluster, Collection, Control, Error, KubeconfigSource, Query, ResourceType,
//!     ShellEnvironment,
//! };
//!
//! async fn show_pods(environment: &ShellEnvironment) -> Result<(), Error> {
//!     let contexts = KubeconfigSource::of_terminal(environment).contexts()?;
//!     let cluster = Cluster::connect(&contexts[0], environment, true, &Control::default())?;
//!     let mut updates = cluster.watch_table(&ResourceType::pods(), &Query::namespace("shop"));
//!     let mut pods = Collection::default();
//!     while let Some(update) = updates.next().await {
//!         pods.apply(update);
//!         println!("{} pods, {:?}", pods.items().len(), pods.state());
//!     }
//!     Ok(())
//! }
//! ```
#![forbid(unsafe_code)]

mod access;
mod changes;
mod check;
mod cluster;
#[cfg(test)]
mod cluster_tests;
mod collection;
mod connection;
mod control;
mod credentials;
mod definition;
mod discovery;
mod drain;
mod engine;
mod error;
mod forward;
mod helm;
#[cfg(any(test, feature = "testing"))]
mod invented;
mod kubeconfig;
mod lines;
mod logs;
mod object;
mod oidc;
mod owners;
mod pods;
mod process;
mod protection;
mod relations;
mod request;
mod resource;
mod rollout;
mod shell;
mod shell_environment;
mod table;
#[cfg(test)]
mod testing;
mod updates;
mod usage;
mod watch;

pub use access::{Action, PermissionRule, Permissions};
pub use changes::{Change, Changed, Propagation, ReviewedChange};
pub use check::Check;
pub use cluster::{Cluster, ClusterVersion};
pub use collection::{Collection, Keyed, Update, WatchState};
pub use control::Control;
pub use drain::{DrainOptions, DrainPlan, DrainPod, DrainProgress, RemainingPod};
pub use error::{Error, FieldConflict, ProgramMessage};
pub use forward::ForwardStatus;
pub use helm::{
    ChartLocation, HELM_STOP_TIME, Release, ReleaseContent, ReleaseStore, ReleaseUpgrade, Releases,
    ReviewedUpgrade,
};
pub use kubeconfig::{Context, KubeconfigSource};
pub use logs::{LogLine, LogQuery, LogSource, LogUpdate};
pub use object::{Content, Object};
pub use owners::Notice;
pub use relations::{Event, Relative, Relatives};
pub use resource::{ObjectKey, ObjectRef, Owner, Resource, ResourceType, Section};
pub use rollout::Revision;
pub use shell::{DebugOptions, Shell, ShellEvent, ShellOptions, WindowSize};
pub use shell_environment::ShellEnvironment;
pub use table::{Cell, Column, ColumnKind, Row};
pub use updates::Updates;
pub use usage::{Amounts, ContainerUsage, Measurement, NodeUsage, PodUsage};
pub use watch::{Namespaces, Query};
