//! Runs programs, and ends them together with their helpers.

use std::{
    ffi::OsStr,
    io,
    process::{Command, ExitStatus, Stdio},
};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::{Error, ShellEnvironment, error::ProgramMessage};

/// The longest message of a program that the crate keeps, in bytes. The end of a
/// message explains the failure.
const LONGEST_MESSAGE: usize = 4000;

/// A program that ended.
pub(crate) struct Finished {
    pub status: ExitStatus,
    /// The standard output. It can contain credentials.
    pub output: Vec<u8>,
    /// The standard error.
    pub message: ProgramMessage,
}

/// Runs a program without a terminal, and waits until it ends. The program ends
/// with all of its helpers if the caller drops the future.
pub(crate) async fn run<I, V>(
    environment: &ShellEnvironment,
    program: &str,
    hint: &str,
    arguments: I,
    variables: V,
) -> Result<Finished, Error>
where
    I: IntoIterator,
    I::Item: AsRef<OsStr>,
    V: IntoIterator,
    V::Item: Variable,
{
    run_with_input(environment, program, hint, arguments, variables, None).await
}

/// Runs a program as [`run`] does, and gives it a text on the standard input. The text
/// can contain credentials, because other programs cannot read it.
pub(crate) async fn run_with_input<I, V>(
    environment: &ShellEnvironment,
    program: &str,
    hint: &str,
    arguments: I,
    variables: V,
    input: Option<&str>,
) -> Result<Finished, Error>
where
    I: IntoIterator,
    I::Item: AsRef<OsStr>,
    V: IntoIterator,
    V::Item: Variable,
{
    let path = environment.find(program).ok_or_else(|| Error::NoProgram {
        program: program.to_owned(),
        hint: hint.to_owned(),
    })?;
    let mut command = tokio::process::Command::new(path);
    command
        .args(arguments)
        .env("PATH", &environment.search_path)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(home) = &environment.home {
        command.env("HOME", home);
    }
    for variable in variables {
        let (name, value) = variable.parts();
        command.env(name, value);
    }
    let mut child = command.spawn()?;
    let mut group = Group(child.id());
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let stdin = child.stdin.take();
    let write = async move {
        let (Some(mut stdin), Some(input)) = (stdin, input) else {
            return Ok(());
        };
        match stdin.write_all(input.as_bytes()).await {
            // The status of a program that ended early explains the reason.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    };
    let (mut output, mut message) = (Vec::new(), Vec::new());
    let (input_result, output_result, message_result, status) = tokio::join!(
        write,
        stdout.read_to_end(&mut output),
        stderr.read_to_end(&mut message),
        child.wait(),
    );
    input_result?;
    output_result?;
    message_result?;
    let status = status?;
    group.0 = None;
    Ok(Finished {
        status,
        output,
        message: ProgramMessage(explain(&message, status)),
    })
}

/// An environment variable.
pub(crate) trait Variable {
    fn parts(&self) -> (&OsStr, &OsStr);
}

impl<N: AsRef<OsStr>, V: AsRef<OsStr>> Variable for (N, V) {
    fn parts(&self) -> (&OsStr, &OsStr) {
        (self.0.as_ref(), self.1.as_ref())
    }
}

/// Ends the process group of a running program.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            end_group(id);
        }
    }
}

/// Ends a process and the helpers that it started. The process must be the
/// leader of its group.
pub(crate) fn end_group(id: u32) {
    // The standard library ends only the process itself.
    let result = Command::new("/bin/kill")
        .args(["-TERM", "--", &format!("-{id}")])
        .stderr(Stdio::null())
        .status();
    if let Err(error) = result {
        log::warn!("Cannot end a program: {error}");
    }
}

/// Returns the end of the messages of a program.
fn explain(message: &[u8], status: ExitStatus) -> String {
    let start = message.len().saturating_sub(LONGEST_MESSAGE);
    let text = String::from_utf8_lossy(&message[start..]);
    match text.trim() {
        "" => format!("The program ended with {status}"),
        text => text.to_owned(),
    }
}
