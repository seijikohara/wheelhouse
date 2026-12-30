//! The result of the diagnosis.

use jiff::Timestamp;

use crate::ObjectRef;

/// A problem of a cluster in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Identifies the problem. The same problem has the same key in the next
    /// diagnosis, so the app can keep a selection.
    pub key: String,
    /// The type of the problem.
    pub problem: Problem,
    /// How urgent the problem is.
    pub severity: Severity,
    /// The object to look at first, such as the Deployment of a pod.
    pub subject: ObjectRef,
    /// The other objects that the problem affects, such as the pods.
    pub affected: Vec<ObjectRef>,
    /// One line, such as `payments-api cannot pull its image: access denied`.
    pub title: String,
    /// One to three sentences. A guess starts with `The most likely cause is`.
    pub explanation: String,
    /// The facts that lead to the finding.
    pub evidence: Vec<Evidence>,
    /// One to three steps to the solution, in a useful order.
    pub next_steps: Vec<Step>,
    /// The log that explains the problem, if a log exists.
    pub logs: Option<LogTarget>,
    /// The time when the problem started, if the cluster reports it.
    pub since: Option<Timestamp>,
}

/// How urgent a problem is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The rest of the application still works, or the problem will come soon.
    Warning,
    /// The object does not do its work now.
    Critical,
}

/// The type of a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Problem {
    /// The API server cannot reach a node, or the node cannot run pods.
    NodeNotReady,
    /// A node runs out of memory, disk space, or processes.
    NodePressure,
    /// A container uses more memory than it may.
    OutOfMemory,
    /// Kubernetes restarts a container because a probe fails.
    FailedProbe,
    /// A program ends although it must run.
    Crash,
    /// A container cannot start its program.
    StartFailure,
    /// The security settings forbid the start of a container.
    SecurityContext,
    /// The node cannot download an image.
    ImagePull,
    /// A ConfigMap, a Secret, or one of its keys does not exist.
    MissingConfiguration,
    /// No node can run a pod.
    Unschedulable,
    /// A volume is not available to a pod.
    Volume,
    /// A pod gets no address in the network.
    PodNetwork,
    /// A pod takes a long time to start.
    SlowStart,
    /// A program runs, but does not answer its readiness probe.
    NotReady,
    /// A node ended a pod to protect itself.
    Evicted,
    /// A pod ended with an error, and nothing starts it again.
    FailedPod,
    /// The cluster rejects the new pods of a workload.
    RejectedPods,
    /// An update of a workload does not finish.
    StuckRollout,
    /// A Job ended without success.
    FailedJob,
    /// A CronJob does not start its Jobs.
    Schedule,
    /// A Service matches no pods.
    NoMatchingPods,
    /// A Service or an Ingress sends requests to a wrong port.
    WrongPort,
    /// An Ingress names an object that does not exist.
    BrokenIngress,
    /// A claim has no volume.
    UnboundClaim,
    /// An autoscaler cannot do its work.
    Autoscaler,
    /// A certificate expired, or expires soon.
    Certificate,
    /// An object cannot disappear after its deletion.
    StuckDeletion,
}

/// A fact in the cluster that supports a finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// An event.
    Event {
        /// The object of the event.
        object: ObjectRef,
        /// The short name, such as `FailedScheduling`.
        reason: String,
        /// The message in its original form.
        message: String,
        /// The number of times that the event happened.
        count: u64,
        /// The last time.
        last_seen: Option<Timestamp>,
    },
    /// A field of an object.
    Field {
        /// The object that contains the field.
        object: ObjectRef,
        /// The place of the field, such as `status.phase`.
        path: String,
        /// The value in its original form.
        value: String,
    },
}

/// A step to the solution of a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// What to do. Names of fields have backticks.
    pub text: String,
    /// The object to open for the step.
    pub object: Option<ObjectRef>,
}

/// The log of a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogTarget {
    /// The pod.
    pub pod: ObjectRef,
    /// The container.
    pub container: String,
    /// Whether the log of the container before the last restart matters.
    pub previous: bool,
}
