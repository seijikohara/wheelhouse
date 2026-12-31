//! The state of the clusters, without any element of the window.

pub mod chain;
pub mod cluster;
pub mod comparison;
pub mod diff;
pub mod forwards;
pub mod graph;
mod insight;
pub mod kinds;
pub mod log;
pub mod proposal;
pub mod release;
pub mod schedule;
pub mod secret;
pub mod usage;

pub use cluster::{ActiveChange, ClusterEvent, ClusterModel, Connection, Destination, DetailTab};
pub use insight::{Insight, Item};
pub use kinds::KindId;

/// A value that a part of the window reads from the cluster.
#[derive(Default)]
pub enum Loaded<T> {
    #[default]
    Reading,
    Ready(T),
    Failed(wheelhouse_core::Error),
}
