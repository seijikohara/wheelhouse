//! The environment that the login shell gives to a terminal.

use std::{
    env,
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::process::CommandExt as _,
    path::{self, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use crate::process::end_group;

/// The search path if the login shell reports none.
const DEFAULT_SEARCH_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const DEFAULT_SHELL: &str = "/bin/zsh";
/// Encloses the values in the output of the login shell. The configuration files
/// of the shell can print other texts.
const MARKER: &str = "__WHEELHOUSE_VALUE__";
/// The time that the configuration files of the login shell can take.
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// The time between two checks of the running shell.
const POLL_INTERVAL: Duration = Duration::from_millis(15);

/// The parts of the environment of a terminal that the crate needs. macOS starts
/// an app without the settings of the login shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellEnvironment {
    /// The folders with authentication programs and `helm`.
    pub search_path: OsString,
    /// The value of `KUBECONFIG`.
    pub kubeconfig: Option<OsString>,
    /// The home folder.
    pub home: Option<PathBuf>,
}

impl ShellEnvironment {
    /// Asks the login shell for its environment. The call can take some seconds,
    /// because it runs the configuration files of the shell.
    pub fn read() -> Self {
        let shell = env::var_os("SHELL").unwrap_or_else(|| DEFAULT_SHELL.into());
        let (search_path, kubeconfig) = ask(&shell, SHELL_TIMEOUT).unwrap_or_else(|| {
            log::warn!("The login shell does not report its environment");
            (DEFAULT_SEARCH_PATH.into(), env::var_os("KUBECONFIG"))
        });
        Self {
            search_path,
            kubeconfig,
            home: env::home_dir(),
        }
    }

    /// Finds a program in the search path. A name with a slash is a path. The result is a
    /// full path, because the program can have another working folder.
    pub(crate) fn find(&self, program: &str) -> Option<PathBuf> {
        let found = if program.contains('/') {
            Some(PathBuf::from(program)).filter(|program| program.is_file())
        } else {
            env::split_paths(&self.search_path)
                .map(|folder| folder.join(program))
                .find(|program| Path::is_file(program))
        };
        path::absolute(found?).ok()
    }
}

/// The search path and `KUBECONFIG`.
type Values = (OsString, Option<OsString>);

/// Returns the values of a login shell.
fn ask(shell: &OsStr, timeout: Duration) -> Option<Values> {
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c"])
        // The syntax also works in fish.
        .arg(format!(
            "printf '%s%s%s%s%s' {MARKER} \"$PATH\" {MARKER} \"$KUBECONFIG\" {MARKER}"
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    let source = child.stdout.take()?;
    let (sender, values) = mpsc::channel();
    thread::spawn(move || sender.send(read_values(source)));
    let values = values.recv_timeout(timeout).ok().flatten();
    thread::spawn(move || end(child, deadline));
    values
}

/// Reads until the last marker. The end of the output can come much later, because
/// the configuration files can start programs that keep the output open.
fn read_values(mut source: impl Read) -> Option<Values> {
    let mut output = Vec::new();
    let mut part = [0; 4096];
    loop {
        let length = source.read(&mut part).ok().filter(|length| *length > 0)?;
        output.extend_from_slice(&part[..length]);
        let text = String::from_utf8_lossy(&output);
        let texts: Vec<&str> = text.split(MARKER).collect();
        if let [_, search_path, kubeconfig, _, ..] = *texts {
            let value = |text: &str| Some(OsString::from(text)).filter(|text| !text.is_empty());
            return Some((value(search_path)?, value(kubeconfig)));
        }
    }
}

/// Waits until the shell ends, and ends it at the deadline.
fn end(mut shell: Child, deadline: Instant) {
    while matches!(shell.try_wait(), Ok(None)) {
        if Instant::now() > deadline {
            end_group(shell.id());
            // An interactive shell ignores the signal of `end_group`.
            let result = shell.kill().and_then(|()| shell.wait());
            if let Err(error) = result {
                log::warn!("Cannot end the login shell: {error}");
            }
            return;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;
    use crate::testing::eventually;

    /// Writes a program that answers in the same way as a login shell.
    fn fake_shell(folder: &Path, script: &str) -> PathBuf {
        let path = folder.join("shell");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_shell_reports_its_environment() {
        let folder = tempfile::tempdir().unwrap();
        // The shell prints a greeting, and then runs the command of the caller.
        let shell = fake_shell(
            folder.path(),
            "echo Welcome\nPATH=/tools:/usr/bin KUBECONFIG=/a:/b /bin/sh -c \"$4\"",
        );
        assert_eq!(
            ask(shell.as_os_str(), SHELL_TIMEOUT),
            Some(("/tools:/usr/bin".into(), Some("/a:/b".into())))
        );
    }

    #[test]
    fn a_shell_without_kubeconfig_reports_none() {
        let folder = tempfile::tempdir().unwrap();
        let shell = fake_shell(
            folder.path(),
            "unset KUBECONFIG\nPATH=/usr/bin /bin/sh -c \"$4\"",
        );
        assert_eq!(
            ask(shell.as_os_str(), SHELL_TIMEOUT),
            Some(("/usr/bin".into(), None))
        );
        assert_eq!(ask(OsStr::new("/usr/bin/true"), SHELL_TIMEOUT), None);
    }

    #[test]
    fn a_program_in_the_background_does_not_delay_the_answer() {
        let folder = tempfile::tempdir().unwrap();
        // The program keeps the output of the shell open.
        let shell = fake_shell(
            folder.path(),
            "sleep 10 &\nPATH=/usr/bin KUBECONFIG=/a /bin/sh -c \"$4\"",
        );
        let start = Instant::now();
        assert_eq!(
            ask(shell.as_os_str(), SHELL_TIMEOUT),
            Some(("/usr/bin".into(), Some("/a".into())))
        );
        assert!(start.elapsed() < SHELL_TIMEOUT, "{:?}", start.elapsed());
    }

    #[test]
    fn a_shell_without_an_answer_ends() {
        let folder = tempfile::tempdir().unwrap();
        // An interactive shell ignores the signal, too.
        let shell = fake_shell(
            folder.path(),
            "trap '' TERM\ntouch \"$0.ready\"\nfor i in 1 2 3 4 5 6 7 8 9 10; do sleep 1; done",
        );
        let child = Command::new(&shell).process_group(0).spawn().unwrap();
        eventually("the start of the shell", || {
            let is_ready = folder.path().join("shell.ready").exists();
            is_ready.then_some(())
        });
        let start = Instant::now();
        end(child, start);
        assert_eq!(ask(shell.as_os_str(), Duration::from_millis(100)), None);
        assert!(start.elapsed() < SHELL_TIMEOUT, "{:?}", start.elapsed());
    }

    #[test]
    fn finds_programs_in_the_search_path() {
        let environment = ShellEnvironment {
            search_path: "/missing:/bin".into(),
            kubeconfig: None,
            home: None,
        };
        assert_eq!(environment.find("ls"), Some("/bin/ls".into()));
        assert_eq!(environment.find("/bin/ls"), Some("/bin/ls".into()));
        assert_eq!(environment.find("no-such-program"), None);
        assert_eq!(environment.find("/bin/no-such-program"), None);
    }
}
