//! Runs programs, and ends them together with their helpers.

use std::{
    ffi::OsStr,
    io,
    path::Path,
    pin::pin,
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    process::Child,
    time::timeout,
};

use crate::{Control, Error, ShellEnvironment, error::ProgramMessage};

/// The longest message of a program that the crate keeps, in bytes. The end of a
/// message explains the failure.
const LONGEST_MESSAGE: usize = 4000;
/// Replaces a secret in the message of a program.
const HIDDEN_SECRET: &str = "<hidden>";

/// A program that ended.
pub(crate) struct Finished {
    pub status: ExitStatus,
    /// The standard output. It can contain credentials.
    pub output: Vec<u8>,
    /// The standard error. It can contain credentials.
    errors: Vec<u8>,
}

impl Finished {
    /// Returns the end of the standard error for the user, without a secret of the caller.
    pub fn message(&self, secret: Option<&str>) -> ProgramMessage {
        let text = String::from_utf8_lossy(&self.errors);
        // The limit can cut the secret, and the rest of it would then stay visible.
        let text = match secret {
            Some(secret) => text.replace(secret, HIDDEN_SECRET),
            None => text.into_owned(),
        };
        let start = text.ceil_char_boundary(text.len().saturating_sub(LONGEST_MESSAGE));
        ProgramMessage(match text[start..].trim() {
            "" => format!("The program ended with {}", self.status),
            text => text.to_owned(),
        })
    }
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
    start(environment, program, hint, arguments, variables, None)?
        .finish(None)
        .await
}

/// Starts a program without a terminal. The program ends with all of its helpers if the
/// caller drops the value. `folder` is the working folder, and `None` means the one of the
/// app.
pub(crate) fn start<I, V>(
    environment: &ShellEnvironment,
    program: &str,
    hint: &str,
    arguments: I,
    variables: V,
    folder: Option<&Path>,
) -> Result<Running, Error>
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    if let Some(home) = &environment.home {
        command.env("HOME", home);
    }
    for variable in variables {
        let (name, value) = variable.parts();
        command.env(name, value);
    }
    let child = command.spawn()?;
    Ok(Running {
        group: Group(child.id()),
        child,
    })
}

/// A program that did not end yet.
pub(crate) struct Running {
    // The end of the group comes before the end of its leader.
    group: Group,
    child: Child,
}

impl Running {
    /// Gives a text to the standard input, and waits until the program ends. The text can
    /// contain credentials, because other programs cannot read it.
    pub async fn finish(mut self, input: Option<&str>) -> Result<Finished, Error> {
        let mut stdin = self.child.stdin.take().expect("piped");
        let mut stdout = self.child.stdout.take().expect("piped");
        let mut stderr = self.child.stderr.take().expect("piped");
        let write = async move {
            match stdin.write_all(input.unwrap_or_default().as_bytes()).await {
                // The status of a program that ended early explains the reason.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            }
        };
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let (input_result, output_result, errors_result, status) = tokio::join!(
            write,
            stdout.read_to_end(&mut output),
            stderr.read_to_end(&mut errors),
            self.child.wait(),
        );
        input_result?;
        output_result?;
        errors_result?;
        let status = status?;
        self.group.0 = None;
        Ok(Finished {
            status,
            output,
            errors,
        })
    }

    /// Waits as [`Self::finish`] does. After a cancellation, the program has some time to
    /// store its state. The caller must not drop the future before its end.
    pub async fn finish_or_stop(
        self,
        input: Option<&str>,
        control: &Control,
        time: Duration,
    ) -> Result<Finished, Error> {
        let id = self.group.0;
        let mut end = pin!(self.finish(input));
        tokio::select! {
            result = &mut end => return result,
            () = control.canceled() => {}
        }
        if let Some(id) = id {
            end_group(id);
        }
        // The app still reads the output. Otherwise, the next message of the program would
        // end it at once.
        if let Ok(result) = timeout(time, &mut end).await {
            return result;
        }
        log::warn!("A stopped program does not end, so the app kills it");
        if let Some(id) = id {
            signal_group(id, "-KILL");
        }
        Err(Error::Canceled)
    }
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
    signal_group(id, "-TERM");
}

fn signal_group(id: u32, signal: &str) {
    // The standard library ends only the process itself.
    let result = Command::new("/bin/kill")
        .args([signal, "--", &format!("-{id}")])
        .stderr(Stdio::null())
        .status();
    if let Err(error) = result {
        log::warn!("Cannot end a program: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::{fs::PermissionsExt as _, process::ExitStatusExt as _},
        thread,
        time::Instant,
    };

    use super::*;
    use crate::testing::{environment, eventually};

    #[test]
    fn a_long_message_contains_no_part_of_a_secret() {
        const SECRET: &str = "0123456789";
        let message = |errors: String, secret: Option<&str>| {
            let finished = Finished {
                status: ExitStatus::from_raw(1 << 8),
                output: Vec::new(),
                errors: errors.into_bytes(),
            };
            finished.message(secret).0
        };
        // The limit can cut the secret at each place.
        for rest in LONGEST_MESSAGE - SECRET.len()..=LONGEST_MESSAGE {
            let text = message(format!("{SECRET}{}", "-".repeat(rest)), Some(SECRET));
            assert!(text.len() <= LONGEST_MESSAGE, "{rest}");
            assert!(
                !text.contains(|letter: char| letter.is_ascii_digit()),
                "{rest}"
            );
        }
        assert_eq!(
            message(format!("{SECRET} expired\n"), Some(SECRET)),
            "<hidden> expired"
        );
        // The limit can cut a character with two bytes.
        let text = message(format!("a{}", "\u{e9}".repeat(LONGEST_MESSAGE)), None);
        assert_eq!(text, "\u{e9}".repeat(LONGEST_MESSAGE / 2));
        let text = message(format!("{}a", "\u{e9}".repeat(LONGEST_MESSAGE)), None);
        assert_eq!(text.len(), LONGEST_MESSAGE - 1);
        assert_eq!(
            message(" \n".to_owned(), None),
            "The program ended with exit status: 1"
        );
    }

    #[test]
    fn a_program_that_ignores_the_signal_ends_after_the_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let script = "#!/bin/sh\ncd \"$(dirname \"$0\")\"\ntrap '' TERM\n\
                      sleep 60 &\necho $! > helper\ntouch started\nsleep 60\n";
        fs::write(path("deaf"), script).unwrap();
        fs::set_permissions(path("deaf"), fs::Permissions::from_mode(0o755)).unwrap();
        let control = Control::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (result, time) = thread::scope(|scope| {
            scope.spawn(|| {
                eventually("the start", || path("started").exists().then_some(()));
                control.cancel();
            });
            runtime.block_on(async {
                let environment = environment(folder.path());
                let none: [(&str, &str); 0] = [];
                let running = start(&environment, "deaf", "", [""], none, None).unwrap();
                let time = Duration::from_millis(500);
                let start = Instant::now();
                (
                    running.finish_or_stop(None, &control, time).await,
                    start.elapsed(),
                )
            })
        });
        assert_eq!(result.err(), Some(Error::Canceled));
        // The upper limit is far below the time of the program, because a busy Mac starts
        // programs slowly.
        assert!((500..30_000).contains(&time.as_millis()), "{time:?}");
        let helper = fs::read_to_string(path("helper")).unwrap();
        eventually("the end of the helper", || {
            let mut check = Command::new("/bin/kill");
            check.args(["-0", helper.trim()]).stderr(Stdio::null());
            (!check.status().unwrap().success()).then_some(())
        });
    }
}
