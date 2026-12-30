//! Opens shells in containers.

use std::{sync::Arc, time::Duration};

use futures_util::SinkExt as _;
use jiff::Timestamp;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::{
    Api,
    api::{AttachParams, AttachedProcess, TerminalSize},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    sync::mpsc,
    time::sleep,
};

use crate::{
    Error,
    connection::Connection,
    object::Object,
    pods::default_container,
    request::{Call, PatchKind},
    resource::ObjectRef,
};

/// Starts the best shell of a container. Many images contain only `sh`.
const DEFAULT_COMMAND: [&str; 3] = [
    "/bin/sh",
    "-c",
    "TERM=xterm-256color; export TERM; \
     if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi",
];
/// The largest part of the output that the crate delivers together, in bytes.
const OUTPUT_SIZE: usize = 32 * 1024;
/// The buffers between the network and the crate, in bytes.
const PIPE_SIZE: usize = 64 * 1024;
/// The number of events that wait for the app. A program that prints more waits.
const WAITING_EVENTS: usize = 16;
/// The time between two checks of a container that starts.
const START_CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// The parts of the reasons for a container that cannot start.
const START_FAILURES: [&str; 5] = ["Err", "Error", "BackOff", "Invalid", "NeverPull"];
const EXIT_CODE_CAUSE: &str = "ExitCode";

/// Selects the program of a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOptions {
    /// The container. `None` selects the main container of the pod.
    pub container: Option<String>,
    /// The program and its arguments.
    pub command: Vec<String>,
    /// The size of the terminal.
    pub size: WindowSize,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            container: None,
            command: DEFAULT_COMMAND.map(str::to_owned).to_vec(),
            size: WindowSize::default(),
        }
    }
}

/// Describes a temporary container for the search for a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugOptions {
    /// The image, such as `busybox`.
    pub image: String,
    /// The container whose processes the new container can see.
    pub target: Option<String>,
    /// The program and its arguments. Without a program, the image selects one.
    pub command: Vec<String>,
    /// The size of the terminal.
    pub size: WindowSize,
}

/// The size of a terminal in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize {
    /// The width.
    pub columns: u16,
    /// The height.
    pub rows: u16,
}

impl Default for WindowSize {
    fn default() -> Self {
        Self {
            columns: 80,
            rows: 24,
        }
    }
}

impl From<WindowSize> for TerminalSize {
    fn from(size: WindowSize) -> Self {
        Self {
            width: size.columns,
            height: size.rows,
        }
    }
}

/// An event of a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// The program printed something. The bytes contain control sequences, and a
    /// character can continue in the next event.
    Output(Vec<u8>),
    /// The program ended with an exit code, or the connection failed. It is the
    /// last event.
    Ended(Result<i32, Error>),
}

/// The keyboard of a shell. The functions do not block. The shell ends when the
/// app drops the stream of its events.
#[derive(Clone, Debug)]
pub struct Shell {
    input: mpsc::UnboundedSender<Input>,
}

enum Input {
    Bytes(Vec<u8>),
    Size(WindowSize),
}

impl Shell {
    /// Sends the input of the user. A shell that ended ignores it.
    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.input.send(Input::Bytes(bytes.into()));
    }

    /// Changes the size of the terminal.
    pub fn resize(&self, size: WindowSize) {
        let _ = self.input.send(Input::Size(size));
    }
}

/// Starts a program in a container.
pub(crate) async fn open_shell(
    connection: &Connection,
    pod: &ObjectRef,
    options: &ShellOptions,
) -> Result<AttachedProcess, Error> {
    connection.protection.refuse()?;
    let container = match &options.container {
        Some(container) => container.clone(),
        None => default_container(&connection.object(pod).await?)?.to_owned(),
    };
    let (name, parameters) = (pod.name(), &terminal(container));
    let open = |pods: Api<_>| async move {
        let command = options.command.clone();
        pods.exec(name, command, parameters).await
    };
    let namespace = pod.namespace().unwrap_or_default();
    connection.open(namespace, open).await
}

fn terminal(container: String) -> AttachParams {
    AttachParams::interactive_tty()
        .container(container)
        .max_stdin_buf_size(PIPE_SIZE)
        .max_stdout_buf_size(PIPE_SIZE)
}

/// Adds a temporary container to a pod, and connects to its program.
pub(crate) async fn open_debugger(
    connection: &Connection,
    pod: &ObjectRef,
    options: &DebugOptions,
) -> Result<AttachedProcess, Error> {
    connection.protection.refuse()?;
    // A pod keeps its temporary containers, so each one needs its own name.
    let name = format!("debugger-{}", Timestamp::now().as_millisecond());
    let mut container = json!({
        "name": name,
        "image": options.image,
        "stdin": true,
        "tty": true,
    });
    if let Some(target) = &options.target {
        container["targetContainerName"] = target.as_str().into();
    }
    if !options.command.is_empty() {
        container["command"] = json!(options.command);
    }
    let path = pod.subresource("ephemeralcontainers");
    let patch = json!({"spec": {"ephemeralContainers": [container]}});
    connection
        .value(&Call::patch(path, PatchKind::Strategic, &patch))
        .await?;
    while !is_started(&connection.object(pod).await?, &name)? {
        sleep(START_CHECK_INTERVAL).await;
    }
    let parameters = &terminal(name);
    let open = |pods: Api<_>| async move { pods.attach(pod.name(), parameters).await };
    let namespace = pod.namespace().unwrap_or_default();
    connection.open(namespace, open).await
}

/// Returns whether a temporary container runs. Fails if it cannot start.
fn is_started(pod: &Object, name: &str) -> Result<bool, Error> {
    let statuses = pod.json()["status"]["ephemeralContainerStatuses"].as_array();
    let Some(status) = statuses
        .into_iter()
        .flatten()
        .find(|status| status["name"] == name)
    else {
        return Ok(false);
    };
    let state = &status["state"];
    let failure = |state: &Value| {
        let text = |field: &str| state[field].as_str().unwrap_or_default().to_owned();
        Error::NotPossible(format!(
            "The container did not start: {} {}",
            text("reason"),
            text("message")
        ))
    };
    if state["terminated"].is_object() {
        return Err(failure(&state["terminated"]));
    }
    let reason = state["waiting"]["reason"].as_str().unwrap_or_default();
    if START_FAILURES.iter().any(|part| reason.contains(part)) {
        return Err(failure(&state["waiting"]));
    }
    Ok(state["running"].is_object())
}

/// Prepares the traffic between the app and a program. The caller must run the
/// returned task.
pub(crate) fn connect_terminal(
    connection: Arc<Connection>,
    process: AttachedProcess,
    size: WindowSize,
) -> (
    Shell,
    impl Future<Output = ()> + Send + 'static,
    mpsc::Receiver<ShellEvent>,
) {
    let (input, inputs) = mpsc::unbounded_channel();
    let (events, receiver) = mpsc::channel(WAITING_EVENTS);
    let shell = Shell { input };
    shell.resize(size);
    let task = async move {
        let end = run(process, inputs, &events).await;
        let end = end.unwrap_or_else(|| {
            Err(Error::Unreachable {
                server: connection.server(),
                message: "the connection to the program ended".to_owned(),
            })
        });
        let _ = events.send(ShellEvent::Ended(end)).await;
    };
    (shell, task, receiver)
}

/// Copies the input and the output until the program ends. Returns `None` if the
/// connection failed.
async fn run(
    mut process: AttachedProcess,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    events: &mpsc::Sender<ShellEvent>,
) -> Option<Result<i32, Error>> {
    let mut stdin = process.stdin()?;
    let mut stdout = process.stdout()?;
    let mut sizes = process.terminal_size()?;
    let status = process.take_status()?;
    let write = async {
        while let Some(input) = inputs.recv().await {
            let is_sent = match input {
                Input::Bytes(bytes) => stdin.write_all(&bytes).await.is_ok(),
                Input::Size(size) => sizes.send(size.into()).await.is_ok(),
            };
            if !is_sent {
                break;
            }
        }
        // The app can drop the keyboard, and still read the output.
        std::future::pending::<()>().await;
    };
    let read = async {
        let mut buffer = vec![0; OUTPUT_SIZE];
        while let Ok(length @ 1..) = stdout.read(&mut buffer).await {
            let output = ShellEvent::Output(buffer[..length].to_vec());
            if events.send(output).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        () = write => {}
        () = read => {}
    }
    status.await.map(|status| exit_code(&status))
}

/// Reads the result of a program.
fn exit_code(status: &Status) -> Result<i32, Error> {
    if status.status.as_deref() == Some("Success") {
        return Ok(0);
    }
    let details = status.details.iter();
    let causes = details.flat_map(|details| details.causes.iter().flatten());
    causes
        .filter(|cause| cause.reason.as_deref() == Some(EXIT_CODE_CAUSE))
        .find_map(|cause| cause.message.as_ref()?.parse().ok())
        .ok_or_else(|| {
            let message = status.message.clone().unwrap_or_default();
            Error::NotPossible(format!("The program ended with an error: {message}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_contains_the_exit_code() {
        let read = |status: Value| exit_code(&serde_json::from_value(status).unwrap());
        assert_eq!(read(json!({"metadata": {}, "status": "Success"})), Ok(0));
        let failure = json!({
            "status": "Failure", "reason": "NonZeroExitCode", "message": "exit code 130",
            "details": {"causes": [{"reason": "ExitCode", "message": "130"}]},
        });
        assert_eq!(read(failure), Ok(130));
        let missing = json!({
            "status": "Failure", "reason": "InternalError", "code": 500,
            "message": "exec: \"bash\": executable file not found",
        });
        assert_eq!(
            read(missing).unwrap_err().to_string(),
            "The program ended with an error: exec: \"bash\": executable file not found"
        );
    }

    #[test]
    fn a_temporary_container_can_fail_to_start() {
        let pod = |state: Value| {
            Object::new(json!({
                "apiVersion": "v1", "kind": "Pod", "metadata": {"name": "a"},
                "status": {"ephemeralContainerStatuses": [{"name": "debugger", "state": state}]},
            }))
            .unwrap()
        };
        let check = |state: Value| is_started(&pod(state), "debugger");
        assert_eq!(check(json!({"running": {}})), Ok(true));
        assert_eq!(
            check(json!({"waiting": {"reason": "ContainerCreating"}})),
            Ok(false)
        );
        let error =
            check(json!({"waiting": {"reason": "ErrImagePull", "message": "no such image"}}))
                .unwrap_err();
        assert_eq!(
            error.to_string(),
            "The container did not start: ErrImagePull no such image"
        );
        assert!(check(json!({"terminated": {"reason": "Completed"}})).is_err());
        assert_eq!(is_started(&pod(json!({})), "other"), Ok(false));
    }
}
