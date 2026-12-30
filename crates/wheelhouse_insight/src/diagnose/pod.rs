//! The problems of pods and of their containers.

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use super::{
    Diagnosis, Draft, EVENT_VALIDITY, RECENT,
    exit::{Exit, explain_exit},
    image::is_image_reason,
    list,
    probe::{ProbeKind, describe, explain_answer, patience, probe_that_stopped, started_at},
    quote,
    start::{start_failure, waiting_message},
};
use crate::{
    LogTarget, ObjectRef, Problem, Severity,
    age::{count, long_duration},
    event::Event,
    object::{condition_with, controller, is_sidecar, items, name, named, namespace, text, time},
};

/// A volume or a network can need a moment for a new pod.
const START_PATIENCE: SignedDuration = SignedDuration::from_mins(1);

/// Most images arrive within this time.
const SLOW_START: SignedDuration = SignedDuration::from_mins(10);

/// The time that a program gets after the limit of its readiness probe.
const READY_PATIENCE: SignedDuration = SignedDuration::from_mins(2);

/// An external controller usually opens a readiness gate within this time.
const GATE_PATIENCE: SignedDuration = SignedDuration::from_mins(5);

/// One restart is an incident, and many restarts are a problem.
const MANY_RESTARTS: i64 = 3;

/// A container of a pod with its specification and its status.
#[derive(Clone, Copy, Debug)]
pub(super) struct Container<'a> {
    pub name: &'a str,
    pub spec: &'a Value,
    pub status: &'a Value,
    is_init: bool,
    /// Whether the pod has more than one container.
    has_siblings: bool,
}

impl<'a> Container<'a> {
    /// Returns the containers with a status. The first ones start first.
    fn all(pod: &'a Value) -> impl Iterator<Item = Self> {
        let (spec, status) = (&pod["spec"], &pod["status"]);
        let count = items(&spec["containers"]).len() + items(&spec["initContainers"]).len();
        [
            ("initContainers", "initContainerStatuses", true),
            ("containers", "containerStatuses", false),
        ]
        .into_iter()
        .flat_map(move |(specs, statuses, is_init)| {
            items(&status[statuses]).iter().map(move |status| {
                let name = text(&status["name"]);
                Self {
                    name,
                    spec: named(&spec[specs], name).unwrap_or(&Value::Null),
                    status,
                    is_init,
                    has_siblings: count > 1,
                }
            })
        })
    }

    pub fn image(&self) -> &'a str {
        // The status contains the name after the resolution, such as a digest.
        self.spec["image"]
            .as_str()
            .unwrap_or_else(|| text(&self.status["image"]))
    }

    pub fn spec_path(&self, field: &str) -> String {
        let list = if self.is_init {
            "initContainers"
        } else {
            "containers"
        };
        format!("spec.{list}[{}].{field}", self.name)
    }

    pub fn status_path(&self, field: &str) -> String {
        let list = if self.is_init {
            "initContainerStatuses"
        } else {
            "containerStatuses"
        };
        format!("status.{list}[{}].{field}", self.name)
    }

    /// Adds the name of the container to the title if the pod has many containers.
    pub fn title(&self, draft: Draft) -> Draft {
        if self.has_siblings {
            draft.container_in_title(self.name)
        } else {
            draft
        }
    }

    fn restarts(&self) -> i64 {
        self.status["restartCount"].as_i64().unwrap_or(0)
    }

    /// Returns the log of the run that ended last.
    fn logs(&self, pod: &Value) -> Option<LogTarget> {
        self.log(pod, !self.status["lastState"]["terminated"].is_null())
    }

    fn log(&self, pod: &Value, previous: bool) -> Option<LogTarget> {
        Some(LogTarget {
            pod: ObjectRef::of(pod)?,
            container: self.name.to_owned(),
            previous,
        })
    }
}

/// Returns the container with an error in a pod that ended.
pub(super) fn failed_container(pod: &Value) -> Option<(Container<'_>, &Value)> {
    Container::all(pod)
        .map(|container| (container, &container.status["state"]["terminated"]))
        .filter(|(_, terminated)| {
            terminated["exitCode"]
                .as_i64()
                .is_some_and(|code| code != 0)
        })
        // After the first error, Kubernetes stops the other containers with a signal.
        .min_by_key(|(_, terminated)| terminated["finishedAt"].as_str())
}

/// Returns the log of the run of a container that ended with its pod.
pub(super) fn final_log(pod: &Value, container: &Container) -> Option<LogTarget> {
    container.log(pod, false)
}

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_pods(&mut self) {
        for pod in self.snapshot.pods() {
            self.check_pod(pod);
        }
    }

    fn check_pod(&mut self, pod: &'a Value) {
        let status = &pod["status"];
        let phase = text(&status["phase"]);
        if phase == "Succeeded" || !pod["metadata"]["deletionTimestamp"].is_null() {
            return;
        }
        if phase == "Failed" {
            self.check_failed_pod(pod);
            return;
        }
        if let Some(id) = self.broken_nodes.get(text(&pod["spec"]["nodeName"])) {
            let severity = Severity::Warning;
            self.drafts.affect(*id, pod, severity);
            self.broken_pods.insert((namespace(pod), name(pod)), *id);
            return;
        }
        if let Some(condition) = condition_with(pod, "PodScheduled", "False") {
            // A person or a queue holds a pod with a scheduling gate.
            if condition["reason"] != "SchedulingGated"
                && let Some(workload) = self.snapshot.workload_of(pod)
            {
                self.check_scheduling(pod, workload, condition);
            }
            return;
        }
        let drafts: Vec<Draft> = Container::all(pod)
            .filter_map(|container| self.check_container(pod, &container))
            .collect();
        if drafts.is_empty() {
            if let Some(draft) = self.check_start(pod).or_else(|| self.check_gates(pod)) {
                self.add_pod_draft(pod, draft);
            }
            return;
        }
        for draft in drafts {
            self.add_pod_draft(pod, draft);
        }
    }

    fn check_container(&self, pod: &'a Value, container: &Container<'a>) -> Option<Draft> {
        let state = &container.status["state"];
        let last = &container.status["lastState"]["terminated"];
        if let Some(reason) = state["waiting"]["reason"].as_str() {
            let is_failure = ["Error", "BackOff", "Rejected"]
                .iter()
                .any(|end| reason.ends_with(end));
            return match reason {
                "CrashLoopBackOff" => self.crash(pod, container, "lastState"),
                _ if is_image_reason(reason) => {
                    let workload = self.snapshot.workload_of(pod)?;
                    Some(self.image_failure(pod, workload, container, reason))
                }
                _ if is_failure => self.failed_start(pod, container),
                // The other reasons belong to a normal start.
                _ => None,
            };
        }
        let terminated = &state["terminated"];
        if !terminated.is_null() {
            // Kubernetes starts the container again in a moment. The first error can
            // be an accident.
            let is_repeated = terminated["exitCode"] != 0
                && container.restarts() > 0
                && pod["spec"]["restartPolicy"] != "Never";
            return is_repeated
                .then(|| self.crash(pod, container, "state"))
                .flatten();
        }
        self.check_last_run(pod, container, last)
            .or_else(|| self.check_readiness(pod, container))
    }

    /// Explains why a container ends again and again. The name of the state selects
    /// the run that ended.
    fn crash(&self, pod: &'a Value, container: &Container<'a>, state: &str) -> Option<Draft> {
        let terminated = &container.status[state]["terminated"];
        let path = format!("{state}.terminated");
        let workload = self.snapshot.workload_of(pod)?;
        let severity = self.severity(&workload);
        let draft = self
            .out_of_memory(pod, container, terminated, &workload, severity)
            .or_else(|| self.failed_probe(pod, container, terminated, &workload, severity))
            .unwrap_or_else(|| {
                let exit = explain_exit(terminated);
                let explanation = exit.explanation();
                let logs = exit.has_log.then(|| container.logs(pod)).flatten();
                let cause = terminated["exitCode"].to_string();
                Draft::new(
                    exit.problem,
                    severity,
                    workload,
                    exit.predicate,
                    explanation,
                )
                .cause(cause)
                .steps(exit.steps)
                .logs(logs)
            });
        let back_off = self.snapshot.events(pod).find(|event| {
            event.message.starts_with("Back-off restarting")
                && event.is_about_container(container.name)
        });
        Some(
            container
                .title(draft)
                .field(
                    pod,
                    container.status_path(&format!("{path}.exitCode")),
                    &terminated["exitCode"],
                )
                .field(
                    pod,
                    container.status_path(&format!("{path}.reason")),
                    &terminated["reason"],
                )
                .field(
                    pod,
                    container.status_path(&format!("{path}.message")),
                    &terminated["message"],
                )
                .field(
                    pod,
                    container.status_path("restartCount"),
                    &container.status["restartCount"],
                )
                .event(pod, back_off),
        )
    }

    fn out_of_memory(
        &self,
        pod: &'a Value,
        container: &Container<'a>,
        terminated: &'a Value,
        workload: &ObjectRef,
        severity: Severity,
    ) -> Option<Draft> {
        if terminated["reason"] != "OOMKilled" {
            return None;
        }
        // The limit can apply to the container or to the whole pod.
        let limit = [&container.spec["resources"], &pod["spec"]["resources"]]
            .into_iter()
            .find_map(|resources| resources["limits"]["memory"].as_str());
        let draft = |explanation: String| {
            Draft::new(
                Problem::OutOfMemory,
                severity,
                workload.clone(),
                "runs out of memory",
                explanation,
            )
            .logs(container.logs(pod))
        };
        Some(match limit {
            Some(limit) => draft(format!(
                "The container used more memory than its limit of {limit}, so the system ended it \
                 (OOMKilled). Kubernetes then started it again."
            ))
            .field(
                pod,
                container.spec_path("resources.limits.memory"),
                &limit.into(),
            )
            .step(format!(
                "Compare the memory use of the container with its limit of {limit}."
            ))
            .step("Raise `resources.limits.memory`, or reduce the memory that the program needs.")
            .step("For Java and Node.js, keep the heap size well below the limit."),
            None => draft(
                "The node had no free memory, so the system ended the container (OOMKilled). The \
                 container has no memory limit, and it can use up the memory of the node."
                    .to_owned(),
            )
            .step("Set `resources.requests.memory` and `resources.limits.memory`.")
            .step("Look for other pods on the node that use much memory."),
        })
    }

    /// Explains a restart after a failed liveness or startup probe.
    fn failed_probe(
        &self,
        pod: &'a Value,
        container: &Container<'a>,
        terminated: &'a Value,
        workload: &ObjectRef,
        severity: Severity,
    ) -> Option<Draft> {
        let events = || {
            self.snapshot
                .events(pod)
                .filter(|event| event.is_about_container(container.name))
        };
        let started = time(&terminated["startedAt"]);
        let (kind, killing) = probe_that_stopped(events(), container.name, started)?;
        let failure = events().find(|event| kind.has_failed(event));
        let probe = &container.spec[kind.field()];
        let (answer, step) = explain_answer(probe, failure.map_or("", |event| event.message));
        let word = kind.word();
        let explanation = format!(
            "Kubernetes tests the container with {}, and starts it again if the test fails. {answer}",
            describe(probe)
        );
        let draft = Draft::new(
            Problem::FailedProbe,
            severity,
            workload.clone(),
            format!("restarts because its {word} probe fails"),
            explanation.trim(),
        )
        .cause(word)
        .step(step)
        .logs(container.logs(pod))
        .event(pod, failure)
        .event(pod, Some(killing));
        Some(match kind {
            ProbeKind::Startup => {
                draft.step("If the program needs more time, raise `failureThreshold` of the probe.")
            }
            _ => draft.step(
                "If the program is slow only at the start, add a `startupProbe` to the container.",
            ),
        })
    }

    /// Reports recent restarts of a container that runs again.
    fn check_last_run(
        &self,
        pod: &'a Value,
        container: &Container<'a>,
        last: &'a Value,
    ) -> Option<Draft> {
        let finished = time(&last["finishedAt"])?;
        if container.restarts() == 0 || self.is_older(Some(finished), RECENT) {
            return None;
        }
        let workload = self.snapshot.workload_of(pod)?;
        let ago = long_duration(self.since(finished));
        let draft = self
            .out_of_memory(pod, container, last, &workload, Severity::Warning)
            .or_else(|| self.failed_probe(pod, container, last, &workload, Severity::Warning));
        let draft = match draft {
            Some(draft) => draft,
            None if container.restarts() >= MANY_RESTARTS && last["exitCode"] != 0 => {
                let exit = explain_exit(last);
                let restarts = count(container.restarts(), "restart");
                Draft::new(
                    Problem::Crash,
                    Severity::Warning,
                    workload,
                    "restarts from time to time",
                    format!(
                        "The container runs now, but it had {restarts}, the last one {ago} ago. {}",
                        exit.fact
                    ),
                )
                .cause("restarts")
                .steps(exit.steps)
                .logs(container.log(pod, true))
            }
            None => return None,
        };
        Some(
            container
                .title(draft)
                .field(
                    pod,
                    container.status_path("lastState.terminated.exitCode"),
                    &last["exitCode"],
                )
                .field(
                    pod,
                    container.status_path("lastState.terminated.finishedAt"),
                    &last["finishedAt"],
                )
                .field(
                    pod,
                    container.status_path("restartCount"),
                    &container.status["restartCount"],
                ),
        )
    }

    /// Reports a container that runs, but that is not ready after a fair time.
    fn check_readiness(&self, pod: &'a Value, container: &Container<'a>) -> Option<Draft> {
        let status = container.status;
        let probe = &container.spec["readinessProbe"];
        // Before the end of the startup probe, the readiness has no meaning.
        let is_waiting = status["ready"] == false
            && status["started"] != false
            && !status["state"]["running"].is_null()
            && !probe.is_null()
            && (!container.is_init || is_sidecar(container.spec));
        if !is_waiting {
            return None;
        }
        let since = [
            started_at(status),
            condition_with(pod, "Ready", "False")
                .and_then(|condition| time(&condition["lastTransitionTime"])),
        ]
        .into_iter()
        .flatten()
        .max();
        if !self.is_older(since, patience(probe).saturating_add(READY_PATIENCE)) {
            return None;
        }
        let workload = self.snapshot.workload_of(pod)?;
        let failure = self.snapshot.events(pod).find(|event| {
            ProbeKind::Readiness.has_failed(event) && event.is_about_container(container.name)
        });
        let (answer, step) = explain_answer(probe, failure.map_or("", |event| event.message));
        let explanation = format!(
            "The container runs, but it does not pass its readiness probe, {}. Services send no \
             requests to the pod until it passes. {answer}",
            describe(probe)
        );
        let severity = self.severity(&workload);
        let draft = Draft::new(
            Problem::NotReady,
            severity,
            workload,
            "runs, but is not ready",
            explanation.trim(),
        )
        .step(step)
        .step("Read the log of the container for errors.")
        .logs(container.log(pod, false))
        .since(since)
        .event(pod, failure)
        .field(pod, container.status_path("ready"), &status["ready"]);
        Some(container.title(draft))
    }

    /// Explains a container that the node could not start.
    fn failed_start(&self, pod: &'a Value, container: &Container<'a>) -> Option<Draft> {
        let workload = self.snapshot.workload_of(pod)?;
        let message = waiting_message(container.status);
        let draft = match self.missing_configuration(pod, &workload, message) {
            Some(draft) => draft,
            None => {
                let Exit {
                    problem,
                    predicate,
                    fact,
                    cause,
                    steps,
                    ..
                } = start_failure(message);
                let severity = self.severity(&workload);
                let explanation = format!("{fact} {cause}");
                container
                    .title(Draft::new(
                        problem,
                        severity,
                        workload,
                        predicate,
                        explanation.trim(),
                    ))
                    .steps(steps)
            }
        };
        let waiting = &container.status["state"]["waiting"];
        Some(
            draft
                .field(
                    pod,
                    container.status_path("state.waiting.reason"),
                    &waiting["reason"],
                )
                .field(
                    pod,
                    container.status_path("state.waiting.message"),
                    &waiting["message"],
                ),
        )
    }

    /// Reports a pod with a node whose containers do not start.
    fn check_start(&self, pod: &'a Value) -> Option<Draft> {
        // The kubelet uses the second reason for all containers of a pod with an init
        // container.
        let is_starting = Container::all(pod).any(|container| {
            let reason = text(&container.status["state"]["waiting"]["reason"]);
            matches!(reason, "ContainerCreating" | "PodInitializing")
        });
        // An init container can work for a long time.
        let is_initializing = Container::all(pod)
            .any(|container| container.is_init && !container.status["state"]["running"].is_null());
        let since = condition_with(pod, "PodScheduled", "True")
            .and_then(|condition| time(&condition["lastTransitionTime"]))
            .or_else(|| time(&pod["metadata"]["creationTimestamp"]));
        if !is_starting || is_initializing || !self.is_older(since, START_PATIENCE) {
            return None;
        }
        let workload = self.snapshot.workload_of(pod)?;
        let events: Vec<&Event> = self
            .snapshot
            .events(pod)
            .filter(|event| !self.is_older(event.last_seen, EVENT_VALIDITY))
            .collect();
        let draft = self
            .volume_failure(pod, &workload, &events)
            .or_else(|| self.network_failure(pod, &workload, &events))
            .or_else(|| self.slow_start(pod, &workload, since, &events))?;
        Some(draft.since(since))
    }

    fn volume_failure(
        &self,
        pod: &'a Value,
        workload: &ObjectRef,
        events: &[&Event],
    ) -> Option<Draft> {
        let is_volume = |event: &&&Event| {
            matches!(
                event.reason,
                "FailedMount" | "FailedAttachVolume" | "FailedMapVolume"
            )
        };
        // The message about the end of the waiting time has no cause.
        let has_cause = |event: &&&Event| !event.message.contains("timed out waiting");
        let event = events
            .iter()
            .filter(is_volume)
            .find(has_cause)
            .or_else(|| events.iter().find(is_volume))?;
        if let Some(draft) = self.missing_configuration(pod, workload, event.message) {
            return Some(draft.event(pod, Some(*event)));
        }
        let severity = self.severity(workload);
        let draft = |predicate: &str, explanation: String| {
            Draft::new(
                Problem::Volume,
                severity,
                workload.clone(),
                predicate,
                explanation,
            )
            .cause(predicate)
            .event(pod, Some(*event))
        };
        let message = event.message;
        Some(
            if message.contains("Multi-Attach") || message.contains("exclusively attached") {
                draft(
                    "waits for a volume that another node uses",
                    "Only one node at a time can use the volume of the pod, and another node still \
                     holds it. The most likely cause is an old pod that still runs on the other \
                     node."
                        .to_owned(),
                )
                .step("Find the other pod with the same claim, and wait for its end or delete it.")
                .step(
                    "For a Deployment, set `strategy.type` to `Recreate`, so that the old pod ends \
                     first.",
                )
            } else {
                draft(
                    "cannot mount a volume",
                    format!(
                        "The node cannot connect a volume to the pod: {}.",
                        quote(message)
                    ),
                )
                .step("Check the claims and the `volumes` of the pod.")
                .step("Check that the storage driver runs on the node.")
            },
        )
    }

    fn network_failure(
        &self,
        pod: &'a Value,
        workload: &ObjectRef,
        events: &[&Event],
    ) -> Option<Draft> {
        let event = events
            .iter()
            .find(|event| matches!(event.reason, "FailedCreatePodSandBox" | "NetworkNotReady"))?;
        let message = event.message.to_lowercase();
        let has_no_address = [
            "failed to assign an ip address",
            "no ip addresses available",
            "no available ip addresses",
            "insufficientfreeaddressesinsubnet",
        ]
        .iter()
        .any(|part| message.contains(part));
        let severity = self.severity(workload);
        let draft = |predicate: &str, explanation: String| {
            Draft::new(
                Problem::PodNetwork,
                severity,
                workload.clone(),
                predicate,
                explanation,
            )
            .cause(predicate)
            .event(pod, Some(*event))
        };
        Some(if has_no_address {
            draft(
                "gets no IP address",
                "The node has no free IP address for the pod. The most likely cause is a subnet \
                 without free addresses, or a limit of the node."
                    .to_owned(),
            )
            .step("Check the free addresses in the subnet of the node.")
            .step("Move pods to other nodes, or add a node in another subnet.")
        } else {
            draft(
                "cannot get a network",
                format!(
                    "The node could not prepare the environment of the pod: {}.",
                    quote(event.message)
                ),
            )
            .step("Check that the pods of the network plugin run on the node.")
            .step("Check the state and the events of the node.")
        })
    }

    fn slow_start(
        &self,
        pod: &'a Value,
        workload: &ObjectRef,
        since: Option<Timestamp>,
        events: &[&Event],
    ) -> Option<Draft> {
        let since = since.filter(|since| self.since(*since) > SLOW_START)?;
        let last = events.first();
        Some(
            Draft::new(
                Problem::SlowStart,
                Severity::Warning,
                workload.clone(),
                "takes long to start",
                format!(
                    "The pod has a node, but its containers did not start within {}. The most \
                     likely cause is a large image, or a volume that is not ready.",
                    long_duration(self.since(since))
                ),
            )
            .step("Check the events of the pod for the current step.")
            .step("Check that the node is healthy.")
            .field(pod, "status.phase", &pod["status"]["phase"])
            .event(pod, last.copied()),
        )
    }

    /// Reports a pod that waits for a condition of another controller.
    fn check_gates(&self, pod: &'a Value) -> Option<Draft> {
        let condition = condition_with(pod, "Ready", "False")
            .filter(|condition| condition["reason"] == "ReadinessGatesNotReady")?;
        let since = time(&condition["lastTransitionTime"]);
        if !self.is_older(since, GATE_PATIENCE) {
            return None;
        }
        let gates: Vec<String> = items(&pod["spec"]["readinessGates"])
            .iter()
            .map(|gate| text(&gate["conditionType"]))
            .filter(|gate| condition_with(pod, gate, "True").is_none())
            .map(|gate| format!("`{gate}`"))
            .collect();
        let workload = self.snapshot.workload_of(pod)?;
        let severity = self.severity(&workload);
        Some(
            Draft::new(
                Problem::NotReady,
                severity,
                workload,
                "waits for a readiness gate",
                format!(
                    "All containers are ready, but another controller must confirm {}. The most \
                     likely cause is a load balancer that does not reach the pod.",
                    list(&gates)
                ),
            )
            .cause("gate")
            .step("Check the controller of the readiness gate, and its health checks.")
            .since(since)
            .condition(pod, condition),
        )
    }

    /// Checks a pod that ended with an error.
    fn check_failed_pod(&mut self, pod: &'a Value) {
        let Some(workload) = self.snapshot.workload_of(pod) else {
            return;
        };
        // The Job counts its failed pods, and explains the last one.
        let owner = controller(pod).map(|owner| text(&owner["kind"]));
        if owner == Some("Job") {
            return;
        }
        let status = &pod["status"];
        let ended = items(&status["conditions"])
            .iter()
            .filter_map(|condition| time(&condition["lastTransitionTime"]))
            .max();
        // A workload replaces a failed pod, and the old pod stays as a record.
        if owner.is_some() && self.is_older(ended, RECENT) {
            return;
        }
        let severity = if owner.is_some() {
            Severity::Warning
        } else {
            Severity::Critical
        };
        let reason = text(&status["reason"]);
        let message = text(&status["message"]);
        let draft = if reason == "Evicted" {
            evicted(workload, severity, message)
        } else if let Some((container, terminated)) = failed_container(pod) {
            let exit = explain_exit(terminated);
            let is_out_of_memory = terminated["reason"] == "OOMKilled";
            let code = &terminated["exitCode"];
            let explanation = if is_out_of_memory {
                "The container used more memory than it may, so the system ended it (OOMKilled)."
                    .to_owned()
            } else {
                exit.explanation()
            };
            let logs = exit.has_log.then(|| final_log(pod, &container)).flatten();
            container
                .title(Draft::new(
                    Problem::FailedPod,
                    severity,
                    workload,
                    format!("ended with exit code {code}"),
                    explanation,
                ))
                .cause(code.to_string())
                .steps(exit.steps.into_iter().take(2))
                .logs(logs)
                .field(
                    pod,
                    container.status_path("state.terminated.exitCode"),
                    code,
                )
                .field(
                    pod,
                    container.status_path("state.terminated.reason"),
                    &terminated["reason"],
                )
        } else {
            let detail = [message, reason, "it reported no reason"]
                .into_iter()
                .find(|text| !text.is_empty())
                .unwrap_or_default();
            Draft::new(
                Problem::FailedPod,
                severity,
                workload,
                "failed on its node",
                format!("The node ended the pod or refused it: {}.", quote(detail)),
            )
            .cause(reason)
            .step("Check the state and the events of the node.")
        };
        let draft = draft
            .since(ended)
            .field(pod, "status.reason", &status["reason"])
            .field(pod, "status.message", &status["message"]);
        let draft = if owner.is_none() {
            draft.step("Delete the pod and create it again, because nothing replaces it.")
        } else {
            draft
        };
        self.add_pod_draft(pod, draft);
    }
}

/// Explains why a node ended a pod to protect itself.
fn evicted(workload: ObjectRef, severity: Severity, message: &str) -> Draft {
    let resource = message
        .split_once("low on resource: ")
        .and_then(|(_, rest)| rest.split_once('.'))
        .map(|(resource, _)| resource);
    let has_storage_limit =
        message.contains("ephemeral") && message.contains("limit") || message.contains("EmptyDir");
    let (explanation, step) = match resource {
        Some("memory") => (
            "The node had too little free memory, so it ended the pod.".to_owned(),
            "Set `resources.requests.memory` to the amount that the program uses, because the node \
             ends pods above their request first.",
        ),
        Some("ephemeral-storage" | "inodes") => (
            "The node had too little free disk space, so it ended the pod.".to_owned(),
            "Reduce the files and logs that the pod writes, or set \
             `resources.requests.ephemeral-storage`.",
        ),
        None if has_storage_limit => (
            format!(
                "The pod wrote more data to the disk than it may: {}.",
                quote(message)
            ),
            "Raise the storage limit, or reduce the files that the pod writes.",
        ),
        _ => (
            format!(
                "The node ended the pod to protect itself: {}.",
                quote(message)
            ),
            "Check the state and the events of the node.",
        ),
    };
    Draft::new(
        Problem::Evicted,
        severity,
        workload,
        "lost a pod because its node was full",
        explanation,
    )
    .cause(resource.unwrap_or_default())
    .step(step)
}
