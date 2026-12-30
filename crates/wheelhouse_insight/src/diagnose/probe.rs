//! The explanation of failed probes.

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use super::quote;
use crate::{
    age::count,
    event::Event,
    object::{items, text, time},
};

/// The defaults of the API server.
const DEFAULT_TIMEOUT_SECONDS: i64 = 1;
const DEFAULT_PERIOD_SECONDS: i64 = 10;
const DEFAULT_FAILURE_THRESHOLD: i64 = 3;

/// The kubelet restarts a container after the first two types of a failed probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProbeKind {
    Liveness,
    Startup,
    Readiness,
}

impl ProbeKind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Liveness => "liveness",
            Self::Startup => "startup",
            Self::Readiness => "readiness",
        }
    }

    pub fn field(self) -> &'static str {
        match self {
            Self::Liveness => "livenessProbe",
            Self::Startup => "startupProbe",
            Self::Readiness => "readinessProbe",
        }
    }

    /// Returns whether the message of an event reports a failure of the probe.
    pub fn has_failed(self, event: &Event) -> bool {
        let (word, message) = (self.word(), event.message);
        // The message starts with `Liveness probe failed` or `Liveness probe errored`.
        event.reason == "Unhealthy"
            && message
                .get(..word.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(word))
    }
}

/// Finds the probe that made the kubelet stop a container.
///
/// The run of the container started at the given time. Earlier events belong to
/// earlier runs.
pub(super) fn probe_that_stopped<'e, 'a>(
    events: impl Iterator<Item = &'e Event<'a>>,
    container: &str,
    started: Option<Timestamp>,
) -> Option<(ProbeKind, &'e Event<'a>)>
where
    'a: 'e,
{
    let prefix = format!("Container {container} failed ");
    events
        .filter(|event| {
            started
                .zip(event.last_seen)
                .is_none_or(|(started, seen)| seen >= started)
        })
        .filter(|event| event.reason == "Killing")
        .find_map(|event| {
            // The message is `Container NAME failed liveness probe, will be restarted`.
            let rest = event.message.strip_prefix(&prefix)?;
            [ProbeKind::Liveness, ProbeKind::Startup]
                .into_iter()
                .find(|kind| rest.starts_with(kind.word()))
                .map(|kind| (kind, event))
        })
}

/// Returns the time in which a new container may fail the probe.
pub(super) fn patience(probe: &Value) -> SignedDuration {
    let number = |field: &str, default: i64| probe[field].as_i64().unwrap_or(default);
    let period = number("periodSeconds", DEFAULT_PERIOD_SECONDS);
    let checks = number("failureThreshold", DEFAULT_FAILURE_THRESHOLD);
    let seconds = number("initialDelaySeconds", 0).saturating_add(period.saturating_mul(checks));
    SignedDuration::from_secs(seconds)
}

/// Describes the check, such as `a request to /healthz on port 8080`.
pub(super) fn describe(probe: &Value) -> String {
    let port = |check: &Value| match &check["port"] {
        Value::String(name) => format!("the port `{name}`"),
        port => format!("port {port}"),
    };
    let (http, tcp, grpc) = (&probe["httpGet"], &probe["tcpSocket"], &probe["grpc"]);
    if !http.is_null() {
        let path = http["path"].as_str().unwrap_or("/");
        format!("a request to `{path}` on {}", port(http))
    } else if !tcp.is_null() {
        format!("a connection to {}", port(tcp))
    } else if !grpc.is_null() {
        format!("a gRPC request on {}", port(grpc))
    } else {
        let command: Vec<&str> = items(&probe["exec"]["command"]).iter().map(text).collect();
        if command.is_empty() {
            "its check".to_owned()
        } else {
            format!("the command `{}`", quote(&command.join(" ")))
        }
    }
}

/// Explains the answer that a probe got: a sentence, and a step to the solution.
pub(super) fn explain_answer(probe: &Value, message: &str) -> (String, String) {
    let lower = message.to_lowercase();
    let has = |part: &str| lower.contains(part);
    let status = lower
        .split_once("statuscode: ")
        .and_then(|(_, rest)| rest.split_whitespace().next()?.parse::<u16>().ok());
    if let Some(status) = status {
        return match status {
            404 => (
                "The program answered with the status 404, so the path of the probe does not \
                 exist."
                    .to_owned(),
                "Correct the `path` of the probe.".to_owned(),
            ),
            401 | 403 => (
                format!(
                    "The program answered with the status {status}, because the probe has no \
                     permission."
                ),
                "Use a path that needs no login for the probe.".to_owned(),
            ),
            _ => (
                format!(
                    "The program answered with the status {status}, so it runs but reports a \
                     problem."
                ),
                "Look in the log for the problem that the program reports, such as a database \
                 that it cannot reach."
                    .to_owned(),
            ),
        };
    }
    if has("connection refused") {
        return (
            "The most likely cause is a program that listens on another port, or that is still \
             starting."
                .to_owned(),
            "Compare the port of the probe with the port in the log of the program.".to_owned(),
        );
    }
    if has("deadline exceeded") || has("timeout") || has("timed out") {
        let limit = probe["timeoutSeconds"]
            .as_i64()
            .unwrap_or(DEFAULT_TIMEOUT_SECONDS);
        return (
            format!(
                "The program did not answer within {}.",
                count(limit, "second")
            ),
            "Check the CPU limit of the container, or raise `timeoutSeconds` of the probe."
                .to_owned(),
        );
    }
    // The answer follows after `probe failed:`.
    let answer = message
        .split_once("probe failed:")
        .map_or("", |(_, answer)| answer.trim());
    let sentence = if answer.is_empty() {
        String::new()
    } else {
        format!("The check reported: {}.", quote(answer))
    };
    (
        sentence,
        "Run the check in the shell of the container, and compare the result.".to_owned(),
    )
}

/// Returns the time when the current run of a container started.
pub(super) fn started_at(container: &Value) -> Option<Timestamp> {
    time(&container["state"]["running"]["startedAt"])
}
