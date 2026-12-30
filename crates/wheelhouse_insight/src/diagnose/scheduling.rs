//! The explanation of pods that no node can run.

use jiff::SignedDuration;
use serde_json::Value;

use super::{Diagnosis, Draft, list, quote, quoted_after};
use crate::{
    ObjectRef, Problem, Quantity,
    object::{items, name, namespace, text, text_entries, time},
    pod_resources,
    resources::amounts,
};

/// A cluster with automatic scaling needs time to add a node.
const PATIENCE: SignedDuration = SignedDuration::from_mins(1);

/// The number of steps in a finding.
const MAX_STEPS: usize = 3;

/// The reason why a node cannot run a pod.
///
/// The order starts with the reasons that a change of the workload solves best. The
/// first reason gives the title.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Obstacle {
    /// The node has too little of a resource.
    Insufficient(String),
    TooManyPods,
    Labels,
    AntiAffinity,
    Affinity,
    Spread,
    /// The volume of the pod belongs to another node or zone.
    VolumeElsewhere,
    VolumeLimit,
    HostPort,
    /// The key and the value of the taint, if the message contains them.
    Taint(String),
    Closed,
    NotReady,
    Pressure,
    Other(String),
}

/// The answer of the scheduler.
#[derive(Debug, Default, PartialEq, Eq)]
struct Answer {
    nodes: i64,
    /// The obstacles with the number of nodes.
    obstacles: Vec<(Obstacle, i64)>,
    /// The sentences without a number of nodes.
    remarks: Vec<String>,
}

/// Reads a message in the form `0/5 nodes are available: 1 Insufficient cpu, 4 node(s)
/// had untolerated taint {a: b}. preemption: …`.
fn parse(message: &str) -> Answer {
    let mut answer = Answer::default();
    let reasons = match message.split_once(" nodes are available:") {
        Some((start, rest)) => {
            let total = start.rsplit('/').next().unwrap_or_default();
            answer.nodes = total.parse().unwrap_or(0);
            rest
        }
        None => message,
    };
    let parts = reasons
        .split(". ")
        .map(str::trim)
        .take_while(|sentence| !sentence.starts_with("preemption:"))
        .flat_map(|sentence| sentence.split(", "))
        .map(|part| part.trim().trim_end_matches('.'))
        .filter(|part| !part.is_empty());
    for part in parts {
        let counted = part
            .split_once(' ')
            .and_then(|(number, reason)| Some((number.parse::<i64>().ok()?, reason)));
        let Some((number, reason)) = counted else {
            answer.remarks.push(part.to_owned());
            continue;
        };
        let obstacle = obstacle(reason);
        match answer
            .obstacles
            .iter_mut()
            .find(|(known, _)| *known == obstacle)
        {
            Some((_, nodes)) => *nodes += number,
            None => answer.obstacles.push((obstacle, number)),
        }
    }
    answer.obstacles.sort();
    answer
}

fn obstacle(reason: &str) -> Obstacle {
    let has = |part: &str| reason.contains(part);
    if let Some(resource) = reason.strip_prefix("Insufficient ") {
        Obstacle::Insufficient(resource.to_owned())
    } else if has("Too many pods") {
        Obstacle::TooManyPods
    } else if has("taint") {
        // Kubernetes 1.38 no longer names the taint.
        let taint = reason
            .split_once('{')
            .and_then(|(_, rest)| rest.split_once('}'))
            .map_or("", |(taint, _)| taint);
        let (key, value) = taint.split_once(':').unwrap_or((taint, ""));
        match key {
            "node.kubernetes.io/unschedulable" => Obstacle::Closed,
            "node.kubernetes.io/not-ready"
            | "node.kubernetes.io/unreachable"
            | "node.kubernetes.io/network-unavailable" => Obstacle::NotReady,
            "node.kubernetes.io/memory-pressure"
            | "node.kubernetes.io/disk-pressure"
            | "node.kubernetes.io/pid-pressure" => Obstacle::Pressure,
            _ if value.trim().is_empty() => Obstacle::Taint(key.to_owned()),
            _ => Obstacle::Taint(format!("{key}={}", value.trim())),
        }
    } else if has("were unschedulable") {
        Obstacle::Closed
    } else if has("node affinity/selector") || has("scheduler-enforced node affinity") {
        Obstacle::Labels
    } else if has("anti-affinity") {
        Obstacle::AntiAffinity
    } else if has("pod affinity") {
        Obstacle::Affinity
    } else if has("topology spread") {
        Obstacle::Spread
    } else if has("volume node affinity conflict")
        || has("PersistentVolume's node affinity")
        || has("available volume zone")
    {
        Obstacle::VolumeElsewhere
    } else if has("max volume count") {
        Obstacle::VolumeLimit
    } else if has("free ports") {
        Obstacle::HostPort
    } else {
        Obstacle::Other(reason.to_owned())
    }
}

impl Obstacle {
    /// Returns the end of the title.
    fn predicate(&self) -> String {
        match self {
            Self::Insufficient(resource) => {
                format!(
                    "does not fit on any node: not enough free {}",
                    noun(resource)
                )
            }
            Self::TooManyPods => "finds no node with room for another pod".to_owned(),
            Self::Labels => "finds no node with the required labels".to_owned(),
            Self::AntiAffinity | Self::Affinity | Self::Spread => {
                "finds no node that meets its placement rules".to_owned()
            }
            Self::VolumeElsewhere | Self::VolumeLimit => {
                "finds no node that can use its volume".to_owned()
            }
            Self::HostPort => "finds no node with its host port free".to_owned(),
            Self::Taint(_) => "finds no node that accepts it".to_owned(),
            Self::Closed | Self::NotReady | Self::Pressure => {
                "finds no node that is open for new pods".to_owned()
            }
            Self::Other(_) => "cannot be placed on a node".to_owned(),
        }
    }

    /// Describes the state of one node or of many nodes.
    fn phrase(&self, is_plural: bool) -> String {
        let choose = |one: &str, many: &str| if is_plural { many } else { one }.to_owned();
        match self {
            Self::Insufficient(resource) => {
                let verb = choose("does not have", "do not have");
                format!("{verb} enough free {}", noun(resource))
            }
            Self::TooManyPods => choose(
                "already runs the maximum number of pods",
                "already run the maximum number of pods",
            ),
            Self::Labels => choose(
                "does not have the labels that the pod requires",
                "do not have the labels that the pod requires",
            ),
            Self::AntiAffinity => choose(
                "already runs a pod that must stay apart from this pod",
                "already run a pod that must stay apart from this pod",
            ),
            Self::Affinity => choose(
                "does not run the pods that this pod must be close to",
                "do not run the pods that this pod must be close to",
            ),
            Self::Spread => "would break the even spread of the pods".to_owned(),
            Self::VolumeElsewhere => "cannot reach the volume of the pod".to_owned(),
            Self::VolumeLimit => choose(
                "already holds the maximum number of volumes",
                "already hold the maximum number of volumes",
            ),
            Self::HostPort => choose(
                "already uses the host port of the pod",
                "already use the host port of the pod",
            ),
            Self::Taint(taint) if taint.is_empty() => choose(
                "has a taint that the pod does not tolerate",
                "have a taint that the pod does not tolerate",
            ),
            Self::Taint(taint) => {
                let verb = choose("is", "are");
                format!("{verb} reserved by the taint `{taint}`")
            }
            Self::Closed => choose("is closed for new pods", "are closed for new pods"),
            Self::NotReady => choose("is not ready", "are not ready"),
            Self::Pressure => choose(
                "runs out of memory, disk space, or processes",
                "run out of memory, disk space, or processes",
            ),
            Self::Other(reason) => {
                let verb = choose("reports", "report");
                format!("{verb} `{}`", quote(reason))
            }
        }
    }

    fn step(&self) -> String {
        match self {
            Self::Insufficient(resource) => format!(
                "Lower `resources.requests` for `{resource}`, stop other pods, or add a node."
            ),
            Self::TooManyPods => "Stop other pods, or add a node.".to_owned(),
            Self::Labels => "Compare `nodeSelector` and `nodeAffinity` of the pod with the labels \
                             of the nodes."
                .to_owned(),
            Self::AntiAffinity => "Add a node, or change the rule in `podAntiAffinity` to a \
                                   preference."
                .to_owned(),
            Self::Affinity => {
                "Check that the pods in the `podAffinity` rule exist and run.".to_owned()
            }
            Self::Spread => "Add a node to the zone with the fewest pods, or relax \
                             `topologySpreadConstraints`."
                .to_owned(),
            Self::VolumeElsewhere => {
                "Add a node to the zone of the volume, or create the volume in \
                                      another zone."
                    .to_owned()
            }
            Self::VolumeLimit => "Add a node, or move other pods with volumes.".to_owned(),
            Self::HostPort => "Remove `hostPort`, and use a Service in its place.".to_owned(),
            Self::Taint(taint) if taint.is_empty() => {
                "Add a toleration for the taint of the nodes, if the pod may run on them."
                    .to_owned()
            }
            Self::Taint(taint) => {
                format!("Add a toleration for `{taint}`, if the pod may run on these nodes.")
            }
            Self::Closed => "Open the closed nodes for new pods (`kubectl uncordon`), if their \
                             maintenance is over."
                .to_owned(),
            Self::NotReady | Self::Pressure => {
                "Repair the nodes with problems, or add a node.".to_owned()
            }
            Self::Other(_) => {
                "Check the events of the pod for the answer of the scheduler.".to_owned()
            }
        }
    }
}

fn noun(resource: &str) -> String {
    match resource {
        "cpu" => "CPU".to_owned(),
        "memory" => "memory".to_owned(),
        "ephemeral-storage" => "disk space".to_owned(),
        other => format!("`{other}`"),
    }
}

impl<'a> Diagnosis<'_, 'a> {
    /// Checks a pod without a node.
    pub(super) fn check_scheduling(
        &mut self,
        pod: &'a Value,
        workload: ObjectRef,
        condition: &'a Value,
    ) {
        // The scheduler stops other pods to make room for this one.
        let has_reserved_node = !text(&pod["status"]["nominatedNodeName"]).is_empty();
        let since = time(&condition["lastTransitionTime"])
            .or_else(|| time(&pod["metadata"]["creationTimestamp"]));
        if has_reserved_node || !self.is_older(since, PATIENCE) {
            return;
        }
        let event = self
            .snapshot
            .events(pod)
            .find(|event| event.reason == "FailedScheduling");
        let message = match text(&condition["message"]) {
            "" => event.map_or("", |event| event.message),
            message => message,
        };
        let answer = parse(message);
        if message.contains("PersistentVolumeClaims") || message.contains("persistent volumes") {
            // The finding about the claim explains the cause.
            let broken = self
                .claims(pod)
                .find_map(|claim| self.broken_claims.get(&(namespace(pod), claim)).copied());
            if let Some(id) = broken {
                let severity = self.severity(&workload);
                self.drafts.affect(id, pod, severity);
                self.broken_pods.insert((namespace(pod), name(pod)), id);
                return;
            }
        }
        let draft = self
            .missing_claim(pod, &workload, message)
            .unwrap_or_else(|| self.unschedulable(pod, workload, message, &answer))
            .since(since)
            .condition(pod, condition)
            // The condition already contains the message of a recent event.
            .event(pod, event.filter(|event| event.message != message));
        self.add_pod_draft(pod, draft);
    }

    fn unschedulable(
        &self,
        pod: &'a Value,
        workload: ObjectRef,
        message: &str,
        answer: &Answer,
    ) -> Draft {
        let severity = self.severity(&workload);
        let draft = |predicate: &str, explanation: String| {
            Draft::new(
                Problem::Unschedulable,
                severity,
                workload.clone(),
                predicate,
                explanation,
            )
            .cause(predicate)
        };
        if message.contains("no nodes available") {
            return draft(
                "waits for a node, but the cluster has none",
                "The cluster has no node that can run pods.".to_owned(),
            )
            .step("Add a node to the cluster.");
        }
        if message.contains("PersistentVolumeClaims") || message.contains("persistent volumes") {
            let claims: Vec<String> = self.claims(pod).map(|name| format!("`{name}`")).collect();
            return draft(
                "waits for its storage",
                "A claim of the pod has no volume yet, and the pod cannot start without it."
                    .to_owned(),
            )
            .step(format!(
                "Check the state and the events of the claim {}.",
                list(&claims)
            ));
        }
        let Some((first, _)) = answer.obstacles.first() else {
            let explanation = if message.is_empty() {
                "The scheduler found no node for the pod, and it reported no reason.".to_owned()
            } else {
                format!(
                    "The scheduler found no node for the pod: {}.",
                    quote(message)
                )
            };
            return draft("cannot be placed on a node", explanation)
                .step("Check the events of the pod for the answer of the scheduler.");
        };
        let states: Vec<String> = answer
            .obstacles
            .iter()
            .map(|(obstacle, nodes)| {
                if answer.nodes == 1 {
                    format!("it {}", obstacle.phrase(false))
                } else {
                    format!("{nodes} {}", obstacle.phrase(*nodes != 1))
                }
            })
            .collect();
        let nodes = if answer.nodes == 1 {
            "The only node cannot run the pod".to_owned()
        } else {
            format!("None of the {} nodes can run the pod", answer.nodes)
        };
        let requirement = self.requirement(pod, first);
        let explanation = format!("{nodes}: {}.{requirement}", list(&states));
        let steps = answer.obstacles.iter().map(|(obstacle, _)| obstacle.step());
        let mut steps: Vec<String> = steps.collect();
        steps.dedup();
        steps.truncate(MAX_STEPS);
        draft(&first.predicate(), explanation).steps(steps)
    }

    /// Returns a sentence about the setting of the pod that causes an obstacle.
    fn requirement(&self, pod: &Value, obstacle: &Obstacle) -> String {
        match obstacle {
            Obstacle::Insufficient(resource) => {
                let Some(request) = pod_resources(pod).requests.get(resource).copied() else {
                    return String::new();
                };
                let sentence = format!(
                    " The pod requests {} of {}",
                    request.display(resource),
                    noun(resource)
                );
                match self.largest_node(resource) {
                    Some(largest) if largest < request => format!(
                        "{sentence}, and even the largest node has only {} in total.",
                        largest.display(resource)
                    ),
                    _ => format!("{sentence}."),
                }
            }
            Obstacle::Labels => {
                let labels: Vec<String> = text_entries(&pod["spec"]["nodeSelector"])
                    .map(|(key, value)| format!("`{key}={value}`"))
                    .collect();
                if labels.is_empty() {
                    String::new()
                } else {
                    format!(" The pod requires a node with {}.", list(&labels))
                }
            }
            _ => String::new(),
        }
    }

    /// Returns the largest amount that a node offers to pods. Returns `None` if the
    /// snapshot can lack a node.
    fn largest_node(&self, resource: &str) -> Option<Quantity> {
        if !self.snapshot.is_complete("", "Node") {
            return None;
        }
        self.snapshot
            .of_kind("", "Node")
            .iter()
            .filter_map(|node| {
                amounts(&node["status"]["allocatable"])
                    .get(resource)
                    .copied()
            })
            .max()
    }

    /// Returns the names of the claims in the volumes of a pod.
    pub(super) fn claims(&self, pod: &'a Value) -> impl Iterator<Item = &'a str> {
        items(&pod["spec"]["volumes"])
            .iter()
            .filter_map(|volume| volume["persistentVolumeClaim"]["claimName"].as_str())
    }

    fn missing_claim(&self, pod: &'a Value, workload: &ObjectRef, message: &str) -> Option<Draft> {
        let claim = quoted_after(message, "persistentvolumeclaim ")?;
        if !message.contains(&format!("persistentvolumeclaim \"{claim}\" not found")) {
            return None;
        }
        let hint = self.spelling_hint("", "PersistentVolumeClaim", namespace(pod), claim);
        Some(
            Draft::new(
                Problem::Volume,
                self.severity(workload),
                workload.clone(),
                format!("waits for the claim {claim}, which does not exist"),
                format!(
                    "The pod mounts the PersistentVolumeClaim `{claim}`, but the namespace `{}` \
                     does not contain it.{hint}",
                    namespace(pod)
                ),
            )
            .cause(claim)
            .step(format!(
                "Create the PersistentVolumeClaim `{claim}`, or correct `claimName` in the workload."
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_of_the_scheduler_has_one_obstacle_for_each_group_of_nodes() {
        let answer = parse(
            "0/9 nodes are available: 1 node(s) were unschedulable, 1 Insufficient cpu, \
             2 node(s) had untolerated taint {dedicated: gpu}, \
             1 node(s) had untolerated taint {node.kubernetes.io/not-ready: }, \
             1 node(s) had untolerated taint {node.kubernetes.io/unreachable: }, \
             2 node(s) didn't match Pod's node affinity/selector, \
             1 node(s) had untolerated taint {node.kubernetes.io/unschedulable: }. \
             preemption: 0/9 nodes are available: 9 Preemption is not helpful for scheduling.",
        );
        assert_eq!(answer.nodes, 9);
        assert_eq!(
            answer.obstacles,
            [
                (Obstacle::Insufficient("cpu".to_owned()), 1),
                (Obstacle::Labels, 2),
                (Obstacle::Taint("dedicated=gpu".to_owned()), 2),
                (Obstacle::Closed, 2),
                (Obstacle::NotReady, 2),
            ]
        );
        assert!(answer.remarks.is_empty());
    }

    #[test]
    fn other_versions_and_remarks_are_readable() {
        // Kubernetes 1.38 leaves out the taint.
        let answer = parse("0/1 nodes are available: 1 node(s) had untolerated taint(s).");
        assert_eq!(answer.obstacles, [(Obstacle::Taint(String::new()), 1)]);
        // Kubernetes 1.23 has another sentence.
        let old =
            "0/1 nodes are available: 1 node(s) had taint {a: }, that the pod didn't tolerate.";
        let answer = parse(old);
        assert_eq!(answer.obstacles, [(Obstacle::Taint("a".to_owned()), 1)]);
        assert_eq!(answer.remarks, ["that the pod didn't tolerate"]);

        let answer = parse(
            "0/3 nodes are available: pod has unbound immediate PersistentVolumeClaims. \
             preemption: 0/3 nodes are available: 3 Preemption is not helpful for scheduling.",
        );
        assert_eq!(answer.nodes, 3);
        assert_eq!(answer.obstacles, []);
        assert_eq!(
            answer.remarks,
            ["pod has unbound immediate PersistentVolumeClaims"]
        );
        assert_eq!(parse(""), Answer::default());
    }
}
