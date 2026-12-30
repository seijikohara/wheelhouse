//! The problems of nodes.

use jiff::SignedDuration;
use serde_json::Value;

use super::{Diagnosis, Draft, quote};
use crate::{
    ObjectRef, Problem, Severity,
    object::{condition, condition_with, name, text, time},
};

/// A new node, and a node after a short interruption, become ready in this time.
const PATIENCE: SignedDuration = SignedDuration::from_mins(2);

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_nodes(&mut self) {
        for node in self.snapshot.of_kind("", "Node") {
            let Some(subject) = ObjectRef::of(node) else {
                continue;
            };
            if let Some(draft) = self.not_ready(node, &subject) {
                let id = self.drafts.add(draft);
                self.broken_nodes.insert(name(node), id);
                // A node without contact has no reliable values for the pressure.
                continue;
            }
            for draft in pressures(node, &subject) {
                self.drafts.add(draft);
            }
        }
    }

    fn not_ready(&self, node: &'a Value, subject: &ObjectRef) -> Option<Draft> {
        let ready = condition(node, "Ready").filter(|condition| condition["status"] != "True")?;
        let since = time(&ready["lastTransitionTime"]);
        if !self.is_older(since, PATIENCE) {
            return None;
        }
        let draft = |predicate: &str, explanation: String| {
            Draft::new(
                Problem::NodeNotReady,
                Severity::Critical,
                subject.clone(),
                predicate,
                explanation,
            )
            .since(since)
            .condition(node, ready)
        };
        let message = text(&ready["message"]);
        // The control plane sets the status `Unknown` after missing reports.
        Some(if ready["status"] == "Unknown" {
            draft(
                "does not answer",
                "The node stopped its reports to the cluster, so the state of its pods is unknown. \
                 The most likely cause is a machine that is off, overloaded, or without a network."
                    .to_owned(),
            )
            .step("Check in the console of your provider whether the machine runs.")
            .step("If the machine does not come back, delete the node to move its pods.")
        } else if message.contains("cni") || message.contains("network plugin") {
            draft(
                "is not ready: its pod network does not work",
                "The network plugin of the node did not start, so the node can run no pods."
                    .to_owned(),
            )
            .step("Check the pods of the network plugin on the node.")
        } else {
            draft(
                "is not ready",
                format!(
                    "The node answers, but it reports that it can run no pods: {}.",
                    quote(message)
                ),
            )
            .step("Check the container runtime and the kubelet on the machine.")
            .step("If the node stays in this state, replace it.")
        })
    }
}

/// Explains the resources that a node runs out of.
fn pressures(node: &Value, subject: &ObjectRef) -> Vec<Draft> {
    let known = [
        (
            "MemoryPressure",
            "is low on memory",
            "The node has little free memory. It accepts fewer new pods, and it can end running \
             pods.",
            [
                "Find the pods on the node with the highest memory use.",
                "Set `resources.requests.memory` for all pods, so that the scheduler spreads them.",
            ],
        ),
        (
            "DiskPressure",
            "is low on disk space",
            "The disk of the node is almost full. The node accepts no new pods, deletes unused \
             images, and can end running pods.",
            [
                "Look for pods on the node that write many files or logs.",
                "Give the node a larger disk.",
            ],
        ),
        (
            "PIDPressure",
            "runs too many processes",
            "The node is close to its limit of processes. It accepts no new pods, and it can end \
             running pods.",
            [
                "Look for pods on the node that start many processes or threads.",
                "Move some of these pods to other nodes.",
            ],
        ),
        (
            "NetworkUnavailable",
            "has no pod network",
            "The network of the node is not configured, so its pods cannot reach other pods.",
            [
                "Check the pods of the network plugin on the node.",
                "Check the network routes of the node in the console of your provider.",
            ],
        ),
    ];
    known
        .into_iter()
        .filter_map(|(kind, predicate, explanation, steps)| {
            let condition = condition_with(node, kind, "True")?;
            let severity = if kind == "NetworkUnavailable" {
                Severity::Critical
            } else {
                Severity::Warning
            };
            let draft = Draft::new(
                Problem::NodePressure,
                severity,
                subject.clone(),
                predicate,
                explanation,
            );
            Some(
                draft
                    .cause(kind)
                    .steps(steps)
                    .since(time(&condition["lastTransitionTime"]))
                    .condition(node, condition),
            )
        })
        .collect()
}
