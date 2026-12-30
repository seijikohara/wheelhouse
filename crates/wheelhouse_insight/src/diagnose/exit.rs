//! The meaning of exit codes.

use serde_json::Value;

use super::{quote, start::runtime_failure};
use crate::{Problem, explain_log, object::text};

/// An exit code above this number contains the number of a signal.
const SIGNAL_BASE: i64 = 128;

/// The last number that an operating system uses for a signal.
const LAST_SIGNAL: i64 = 64;

/// The end of a program in plain words.
#[derive(Debug)]
pub(super) struct Exit {
    pub problem: Problem,
    /// The title for a container that Kubernetes starts again and again.
    pub predicate: String,
    /// A sentence about the facts.
    pub fact: String,
    /// A sentence about the likely cause.
    pub cause: String,
    pub steps: Vec<String>,
    /// Whether the program started, so that a log can exist.
    pub has_log: bool,
}

impl Exit {
    fn new(predicate: impl Into<String>, fact: impl Into<String>, cause: &str) -> Self {
        Self {
            problem: Problem::Crash,
            predicate: predicate.into(),
            fact: fact.into(),
            cause: cause.to_owned(),
            steps: vec!["Read the last lines of the log.".to_owned()],
            has_log: true,
        }
    }

    fn steps<const N: usize>(mut self, steps: [&str; N]) -> Self {
        self.steps.extend(steps.map(str::to_owned));
        self
    }

    fn of_command(mut self) -> Self {
        self.problem = Problem::StartFailure;
        self
    }

    /// Returns the sentences for an explanation.
    pub fn explanation(&self) -> String {
        format!("{} {}", self.fact, self.cause).trim().to_owned()
    }
}

/// Explains the state `terminated` of a container. The caller handles the reason
/// `OOMKilled`, because its explanation needs the memory limit.
pub(super) fn explain_exit(terminated: &Value) -> Exit {
    let message = text(&terminated["message"]);
    let mut exit = explain_code(
        terminated["exitCode"].as_i64(),
        text(&terminated["reason"]),
        message,
    );
    // With the policy `FallbackToLogsOnError`, the message is the end of the log.
    if exit.has_log
        && let Some(clue) = explain_log(message)
    {
        exit.cause = clue.explanation;
    }
    exit
}

fn explain_code(code: Option<i64>, reason: &str, message: &str) -> Exit {
    match (code, reason) {
        // containerd uses the first reason, and Docker the second one.
        (_, "StartError" | "ContainerCannotRun") => runtime_failure(message),
        (_, "ContainerStatusUnknown" | "Unknown") => Exit::new(
            "lost its container",
            "The node lost track of the container, so the real exit code is unknown.",
            "The most likely cause is a restart of the node or of its container runtime.",
        )
        .steps(["Check the state and the events of the node."]),
        (None, _) => Exit::new(
            "keeps crashing",
            "The container ends after each start, and the cluster does not report an exit code.",
            "",
        ),
        (Some(0), _) => Exit::new(
            "stops right after each start",
            "The program ended without an error (exit code 0), but Kubernetes expects it to run \
             all the time.",
            "The most likely cause is a start command that finishes at once.",
        )
        .steps([
            "Set `command` to a program that keeps running in the foreground.",
            "If the work has an end, run it as a Job.",
        ]),
        (Some(126), _) => Exit::new(
            "cannot run its start command",
            "The shell found the command, but it could not run it (exit code 126).",
            "The most likely cause is a file without the permission to execute.",
        )
        .steps(["Check `command` and `args`, and run `chmod +x` for the file in the image."])
        .of_command(),
        (Some(127), _) => Exit::new(
            "cannot find its start command",
            "The shell did not find the command (exit code 127).",
            "The most likely cause is a spelling error, or a program that the image does not \
             contain.",
        )
        .steps(["Compare `command` and `args` with the files in the image."])
        .of_command(),
        (Some(2), _) => Exit::new(
            "keeps crashing with exit code 2",
            "The program reported an error and ended with exit code 2.",
            "Many programs use this code for wrong arguments.",
        )
        .steps(["Check `command` and `args` of the container."]),
        (Some(code), _) if (1..=LAST_SIGNAL).contains(&(code - SIGNAL_BASE)) => {
            explain_signal(code)
        }
        (Some(code), _) => Exit::new(
            format!("keeps crashing with exit code {code}"),
            format!("The program reported an error and ended with exit code {code}."),
            "The reason is in its log, because Kubernetes does not know it.",
        )
        .steps(["Check the settings, the credentials, and the servers that the program needs."]),
    }
}

fn explain_signal(code: i64) -> Exit {
    let signal = code - SIGNAL_BASE;
    match signal {
        6 => Exit::new(
            "keeps aborting",
            "The program ended itself after an internal error (signal 6, exit code 134).",
            "The reason is in its log.",
        )
        .steps(["Report the error to the developers of the program."]),
        9 => Exit::new(
            "is killed again and again",
            "The system ended the program by force (signal 9, exit code 137).",
            "The most likely cause is a program that did not end in time after a stop request, or \
             a node without free memory.",
        )
        .steps([
            "Check the events of the pod for failed probes.",
            "Check the memory of the node and the memory limit of the container.",
        ]),
        11 => Exit::new(
            "crashes with a memory access error",
            "The program accessed memory that does not belong to it (signal 11, exit code 139).",
            "The most likely cause is a defect in the program or in one of its native libraries.",
        )
        .steps(["Try the previous version of the image."]),
        15 => Exit::new(
            "is stopped again and again",
            "The program got a stop request and ended (signal 15, exit code 143).",
            "The most likely cause is a failing probe, or another process that stops the program.",
        )
        .steps(["Check the events of the pod for failed probes."]),
        _ => Exit::new(
            format!("keeps crashing with signal {signal}"),
            format!("The signal {signal} ended the program (exit code {code})."),
            "",
        ),
    }
}

/// Explains a failure of the container runtime without a known form.
pub(super) fn unknown_start_failure(message: &str) -> Exit {
    let fact = if message.trim().is_empty() {
        "The node could not start the container, and it reported no reason.".to_owned()
    } else {
        format!(
            "The node could not start the container: {}.",
            quote(message)
        )
    };
    Exit {
        problem: Problem::StartFailure,
        predicate: "cannot start its container".to_owned(),
        fact,
        cause: String::new(),
        steps: vec![
            "Compare the message with the settings of the container.".to_owned(),
            "Check the events of the pod.".to_owned(),
        ],
        has_log: false,
    }
}
