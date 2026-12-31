//! Runs the programs that sign a user in, such as `aws eks get-token`.

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use kube::config::{AuthInfo, ExecConfig, ExecInteractiveMode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{Error, ShellEnvironment, error::ProgramMessage, process};

/// The time for a sign-in. Some programs open a browser and wait for the user.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
/// The crate renews credentials that expire within this time.
pub(crate) const EXPIRY_MARGIN: SignedDuration = SignedDuration::from_secs(60);
/// The variable that tells a program about the cluster and the terminal.
const EXEC_INFO: &str = "KUBERNETES_EXEC_INFO";
const DEFAULT_VERSION: &str = "client.authentication.k8s.io/v1";
const DEFAULT_HINT: &str = "Install it, and then reconnect";

/// The program in the kubeconfig that returns the credentials.
pub(crate) struct CredentialProgram {
    program: String,
    arguments: Vec<String>,
    /// The variables from the kubeconfig, and the description of the cluster.
    variables: Vec<(String, String)>,
    hint: String,
    environment: ShellEnvironment,
}

/// The credentials of a user. The type has no debug output.
pub(crate) struct Credentials {
    status: Status,
    /// The time when the credentials end.
    pub expires_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct Answer {
    status: Option<Status>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    token: Option<String>,
    client_certificate_data: Option<String>,
    client_key_data: Option<String>,
    expiration_timestamp: Option<String>,
}

impl CredentialProgram {
    /// Takes the program out of the connection settings.
    pub fn take(
        user: &mut AuthInfo,
        environment: &ShellEnvironment,
    ) -> Result<Option<Self>, Error> {
        let Some(exec) = user.exec.take() else {
            return Ok(None);
        };
        let program = exec.command.clone().unwrap_or_default();
        if exec.interactive_mode == Some(ExecInteractiveMode::Always) {
            return Err(Error::Authentication {
                program,
                message: ProgramMessage(
                    "The program needs a terminal. Sign in with it in a terminal, and use \
                     credentials that do not need one"
                        .to_owned(),
                ),
            });
        }
        let mut variables: Vec<(String, String)> = exec
            .env
            .iter()
            .flatten()
            .filter_map(|variable| {
                Some((
                    variable.get("name")?.clone(),
                    variable.get("value")?.clone(),
                ))
            })
            .collect();
        variables.push((EXEC_INFO.to_owned(), describe(&exec)?.to_string()));
        Ok(Some(Self {
            program,
            arguments: exec.args.unwrap_or_default(),
            variables,
            hint: exec.install_hint.unwrap_or_else(|| DEFAULT_HINT.to_owned()),
            environment: environment.clone(),
        }))
    }

    /// Runs the program.
    pub async fn sign_in(&self) -> Result<Credentials, Error> {
        let failure = |message: String| Error::Authentication {
            program: self.program.clone(),
            message: ProgramMessage(message),
        };
        let run = process::run(
            &self.environment,
            &self.program,
            &self.hint,
            &self.arguments,
            self.variables.iter().cloned(),
        );
        let finished = timeout(SIGN_IN_TIMEOUT, run)
            .await
            .map_err(|_| failure("The program does not end".to_owned()))??;
        if !finished.status.success() {
            return Err(Error::Authentication {
                program: self.program.clone(),
                message: finished.message,
            });
        }
        // The parser can quote the output in its error, so the error stays here.
        let answer: Option<Answer> = serde_json::from_slice(&finished.output).ok();
        let status = answer
            .and_then(|answer| answer.status)
            .filter(|status| {
                status.token.is_some()
                    || status.client_certificate_data.is_some() && status.client_key_data.is_some()
            })
            .ok_or_else(|| failure("The answer has an unknown format".to_owned()))?;
        let expires_at = status
            .expiration_timestamp
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| failure("The answer has no valid expiration time".to_owned()))?;
        Ok(Credentials { status, expires_at })
    }
}

impl Credentials {
    /// Adds the credentials to the connection settings.
    pub fn add_to(self, user: &mut AuthInfo) {
        let Status {
            token,
            client_certificate_data,
            client_key_data,
            ..
        } = self.status;
        user.token = token.map(Into::into);
        // A kubeconfig contains certificates in the Base64 encoding.
        user.client_certificate_data = client_certificate_data.map(encode);
        user.client_key_data = client_key_data.map(encode).map(Into::into);
    }
}

/// Returns whether credentials end too soon for another request.
pub(crate) fn is_expiring(expires_at: Option<Timestamp>) -> bool {
    // A subtraction from the time of a program can leave the valid range.
    expires_at.is_some_and(|time| time <= Timestamp::now() + EXPIRY_MARGIN)
}

fn encode(text: String) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    STANDARD.encode(text)
}

/// Returns the description of the cluster for the program.
fn describe(exec: &ExecConfig) -> Result<Value, Error> {
    let mut spec = json!({"interactive": false});
    if let Some(cluster) = &exec.cluster {
        spec["cluster"] = serde_json::to_value(cluster)
            .map_err(|_| Error::NotPossible("The cluster has no valid description".to_owned()))?;
    }
    Ok(json!({
        "apiVersion": exec.api_version.as_deref().unwrap_or(DEFAULT_VERSION),
        "kind": "ExecCredential",
        "spec": spec,
    }))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _, path::Path, time::Instant};

    use super::*;

    fn program(folder: &Path, script: &str, exec: Value) -> CredentialProgram {
        let path = folder.join("get-token");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let mut user = AuthInfo {
            exec: Some(serde_json::from_value(exec).unwrap()),
            ..AuthInfo::default()
        };
        let mut search_path = folder.as_os_str().to_owned();
        search_path.push(":/usr/bin:/bin");
        let environment = ShellEnvironment {
            search_path,
            kubeconfig: None,
            home: None,
        };
        let program = CredentialProgram::take(&mut user, &environment);
        assert!(user.exec.is_none());
        program.unwrap().unwrap()
    }

    fn sign_in(program: &CredentialProgram) -> Result<Credentials, Error> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(program.sign_in())
    }

    #[test]
    fn a_program_returns_a_token() {
        let folder = tempfile::tempdir().unwrap();
        // The program finds itself in the search path, and gets its settings.
        let script = r#"
case "$KUBERNETES_EXEC_INFO" in *'"interactive":false'*) ;; *) exit 9;; esac
printf '{"status": {"token": "%s-%s", "expirationTimestamp": "2020-01-01T00:00:00Z"}}' "$1" "$PROFILE""#;
        let program = program(
            folder.path(),
            script,
            json!({
                "command": "get-token",
                "args": ["blue"],
                "env": [{"name": "PROFILE", "value": "shop"}],
            }),
        );
        let credentials = sign_in(&program).ok().unwrap();
        assert!(is_expiring(credentials.expires_at));
        assert!(!is_expiring(None));
        assert!(is_expiring(Some(Timestamp::MIN)) && !is_expiring(Some(Timestamp::MAX)));
        assert_eq!(credentials.status.token.as_deref(), Some("blue-shop"));
    }

    #[test]
    fn a_failed_program_explains_the_reason() {
        let folder = tempfile::tempdir().unwrap();
        let script = "echo hunter2\necho 'The SSO session has expired' >&2\nexit 255";
        let program = program(folder.path(), script, json!({"command": "get-token"}));
        let error = sign_in(&program).err().unwrap();
        assert_eq!(
            error.to_string(),
            "`get-token` returned no credentials: The SSO session has expired"
        );
        assert!(!format!("{error:?}").contains("SSO"));
    }

    #[test]
    fn an_unknown_answer_stays_secret() {
        let folder = tempfile::tempdir().unwrap();
        for output in ["hunter2", r#"{"status": "hunter2"}"#, "{\"status\": {}}"] {
            let script = format!("echo '{output}'");
            let program = program(folder.path(), &script, json!({"command": "get-token"}));
            let error = sign_in(&program).err().unwrap();
            assert!(!format!("{error} {error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn a_missing_program_has_a_hint() {
        let folder = tempfile::tempdir().unwrap();
        let program = program(
            folder.path(),
            "",
            json!({"command": "no-such-program", "installHint": "Run `brew install it`"}),
        );
        assert_eq!(
            sign_in(&program).err().unwrap().to_string(),
            "The program `no-such-program` is not installed. Run `brew install it`"
        );
    }

    #[test]
    fn an_abandoned_program_ends_with_its_helpers() {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("late");
        let script = format!("(sleep 2; touch '{}') &\nwait", mark.display());
        let program = program(folder.path(), &script, json!({"command": "get-token"}));
        let start = Instant::now();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime
            .block_on(async { timeout(Duration::from_millis(500), program.sign_in()).await });
        assert!(result.is_err() && start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_secs(3));
        assert!(!mark.exists());
    }
}
