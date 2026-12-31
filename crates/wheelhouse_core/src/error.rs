//! The errors of this crate.

use std::{fmt, io, path::PathBuf, time::Duration};

use http::StatusCode;
use jiff::Timestamp;
use kube::{client::AuthError, core::Status};
use serde_json::Value;

use crate::RemainingPod;

/// The longest part of an unknown response that an error contains, in characters.
const LONGEST_EXCERPT: usize = 300;
/// The shortest pause that a message shows in minutes.
const LONG_PAUSE: Duration = Duration::from_secs(120);
/// The cause of the Kubernetes API for a field that belongs to another manager.
const CAUSE_FIELD_MANAGER: &str = "FieldManagerConflict";

/// Explains why a function of this crate failed. The text describes the problem
/// first and the solution second.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A kubeconfig file is not readable or not valid.
    #[error("{} cannot be read: {message}", .path.display())]
    Kubeconfig {
        /// The file.
        path: PathBuf,
        /// The reason. It never contains parts of the file.
        message: String,
    },
    /// The kubeconfig files do not describe the context completely.
    #[error("The kubeconfig does not describe the context {context:?} completely: {message}")]
    Context {
        /// The name of the context.
        context: String,
        /// The missing or wrong part.
        message: String,
    },
    /// The context leads to another server than at the time of the selection. The
    /// kubeconfig files changed meanwhile.
    #[error(
        "The context {context:?} leads to {server} now. Read the contexts again, and select it again"
    )]
    ServerChanged {
        /// The name of the context.
        context: String,
        /// The new address of the API server.
        server: String,
    },
    /// A program that the crate needs is not installed.
    #[error("The program `{program}` is not installed. {hint}")]
    NoProgram {
        /// The name of the program.
        program: String,
        /// Tells how to install the program.
        hint: String,
    },
    /// The program that the kubeconfig names for the authentication failed.
    #[error("`{program}` returned no credentials: {message}")]
    Authentication {
        /// The program without its arguments, because these can contain secrets.
        program: String,
        /// The explanation of the program.
        message: ProgramMessage,
    },
    /// The sign-in of the user ends soon, and `helm` cannot renew it. The change did not run.
    /// To run it, call the function again with the time after the user accepted it.
    #[error("The sign-in ends at {0}, and Helm cannot renew it. The change did not run")]
    SignInEnds(Timestamp),
    /// The API server does not know the user.
    #[error("The cluster rejected your credentials. Sign in again, and then reconnect")]
    Unauthorized,
    /// The user has no permission.
    #[error("You have no permission: {0}")]
    Forbidden(String),
    /// The object or the type does not exist.
    #[error("{0}")]
    NotFound(String),
    /// Another person or program changed the same part of the object.
    #[error("{message}")]
    Conflict {
        /// The explanation.
        message: String,
        /// The parts of the object with a conflict.
        fields: Vec<FieldConflict>,
    },
    /// The object is not the one that the user reviewed. The crate did not change it. A
    /// new preview shows the present object.
    #[error("{0}. The change did not run. Review it again")]
    Outdated(String),
    /// The object is not valid.
    #[error("{0}")]
    Invalid(String),
    /// The API server rejected the request for another reason.
    #[error("The cluster rejected the request: {message}")]
    Rejected {
        /// The HTTP status.
        code: u16,
        /// The explanation of the API server.
        message: String,
    },
    /// The API server or the identity provider of the user cannot be reached.
    #[error("{server} cannot be reached: {message}. Check the network and the VPN")]
    Unreachable {
        /// The address of the API server, or the name of the identity provider.
        server: String,
        /// The reason.
        message: String,
    },
    /// The identity provider of the user accepts no more requests at the moment. The sign-in
    /// of the user stays valid.
    #[error("{provider} is busy. Wait for {}, and try again", in_words(*.pause))]
    ProviderBusy {
        /// The name of the identity provider.
        provider: String,
        /// The time that the provider requests.
        pause: Option<Duration>,
    },
    /// The identity provider of the user has an internal problem. The sign-in of the user
    /// stays valid.
    #[error(
        "{provider} answered with the HTTP status {code}. Wait for {}, and try again",
        in_words(*.pause)
    )]
    ProviderFailed {
        /// The name of the identity provider.
        provider: String,
        /// The HTTP status.
        code: u16,
        /// The time that the provider requests.
        pause: Option<Duration>,
    },
    /// The certificate of the API server is not trusted.
    #[error(
        "The certificate of {server} is not trusted: {message}. \
         Check the certificate authority in the kubeconfig"
    )]
    Certificate {
        /// The address of the API server.
        server: String,
        /// The reason.
        message: String,
    },
    /// The context is protected, so the crate refuses every change.
    #[error("The context {0:?} is protected. Remove the protection to change the cluster")]
    Protected(String),
    /// The user canceled the operation.
    #[error("The operation was canceled")]
    Canceled,
    /// The app sent a change, but it does not know the result. The change can be in
    /// effect, so read the object again.
    #[error("The change can be in effect. {0}")]
    Unconfirmed(Box<Error>),
    /// The operation took too long.
    #[error("{0}")]
    TimedOut(String),
    /// The metrics server is not installed.
    #[error("The cluster reports no resource usage. Install metrics-server to see it")]
    NoMetrics,
    /// A program ended with an error.
    #[error("{message}")]
    Command {
        /// The program and its arguments without quotation marks. A shell can read them
        /// differently.
        command: String,
        /// The explanation of the program.
        message: ProgramMessage,
    },
    /// The text is not valid YAML.
    #[error("The YAML is not valid: {0}")]
    Yaml(String),
    /// The API server returned something that this crate does not understand.
    #[error("The cluster returned an unknown answer for {0}")]
    UnknownResponse(String),
    /// The operation does not fit the state of the object.
    #[error("{0}")]
    NotPossible(String),
    /// Some objects are changed, but the next one failed.
    #[error("{done} of {total} objects are changed. The next one failed: {error}")]
    Partial {
        /// The number of changed objects.
        done: usize,
        /// The number of all objects.
        total: usize,
        /// The reason of the failure.
        error: Box<Error>,
    },
    /// A drain ended before its last pod. The node stays closed for new pods.
    #[error(
        "The drain stopped: {error}. {node} stays closed for new pods. Pods that still run: {}",
        .remaining.len()
    )]
    DrainStopped {
        /// The name of the node.
        node: String,
        /// The pods that still ran at the last answer of the cluster.
        remaining: Vec<RemainingPod>,
        /// The reason. [`Self::Canceled`] means that the user stopped the drain.
        error: Box<Error>,
    },
    /// The operating system returned an error.
    #[error("{0}")]
    Io(String),
}

/// A part of an object that two people or programs want to set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldConflict {
    /// The path of the field, such as `.spec.replicas`.
    pub field: String,
    /// The program that manages the field. `None` if it is not known.
    pub manager: Option<String>,
}

/// The messages that a program printed on its standard error. The debug output
/// hides the text, because a program can print credentials there.
#[derive(Clone, PartialEq, Eq)]
pub struct ProgramMessage(pub(crate) String);

impl ProgramMessage {
    /// Returns the text for the user.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProgramMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for ProgramMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ProgramMessage({} bytes)", self.0.len())
    }
}

/// The part of a kube error that means a change of a protected context.
#[derive(Debug, thiserror::Error)]
#[error("the context {0:?} is protected")]
pub(crate) struct ProtectedRequest(pub String);

impl Error {
    /// Returns whether the resource version of a request is too old.
    pub(crate) fn is_expired(&self) -> bool {
        matches!(self, Self::Rejected { code, .. } if *code == StatusCode::GONE.as_u16())
    }

    /// Returns whether the same request can succeed after a short time.
    pub(crate) fn is_temporary(&self) -> bool {
        match self {
            Self::Unconfirmed(error) => error.is_temporary(),
            Self::Unreachable { .. } | Self::ProviderBusy { .. } | Self::ProviderFailed { .. } => {
                true
            }
            Self::Rejected { code, .. } => [
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::BAD_GATEWAY,
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::GATEWAY_TIMEOUT,
            ]
            .iter()
            .any(|temporary| temporary.as_u16() == *code),
            _ => false,
        }
    }

    /// Returns whether the API server does not support the request.
    pub(crate) fn is_unsupported(&self) -> bool {
        matches!(self, Self::Rejected { code, .. }
            if *code == StatusCode::METHOD_NOT_ALLOWED.as_u16()
                || *code == StatusCode::NOT_ACCEPTABLE.as_u16())
    }

    /// Explains the answer of an API server that rejects a request.
    pub(crate) fn from_response(code: StatusCode, body: &[u8]) -> Self {
        match serde_json::from_slice::<Status>(body) {
            Ok(status) if !status.message.is_empty() => {
                Self::from_status(&status.with_code(code.as_u16()))
            }
            _ if code == StatusCode::UNAUTHORIZED => Self::Unauthorized,
            // A proxy between the app and the cluster answers with its own text.
            _ => Self::Rejected {
                code: code.as_u16(),
                message: format!("{code}. {}", excerpt(&String::from_utf8_lossy(body))),
            },
        }
    }

    /// Explains the status object of the Kubernetes API.
    pub(crate) fn from_status(status: &Status) -> Self {
        let message = status.message.clone();
        match StatusCode::from_u16(status.code).unwrap_or_default() {
            StatusCode::UNAUTHORIZED => Self::Unauthorized,
            StatusCode::FORBIDDEN => Self::Forbidden(message),
            StatusCode::NOT_FOUND => Self::NotFound(message),
            StatusCode::CONFLICT if !status.is_already_exists() => Self::Conflict {
                message,
                fields: field_conflicts(status),
            },
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Self::Invalid(message),
            code => Self::Rejected {
                code: status.code,
                // The causes of a forbidden eviction name the disruption budget.
                message: match code {
                    StatusCode::TOO_MANY_REQUESTS => with_causes(message, status),
                    _ => message,
                },
            },
        }
    }

    /// Explains a failed connection.
    pub(crate) fn from_transport(error: &(dyn std::error::Error + 'static), server: &str) -> Self {
        let mut message = error.to_string();
        let mut current = Some(error);
        while let Some(error) = current {
            if let Some(rustls::Error::InvalidCertificate(_)) = error.downcast_ref() {
                return Self::Certificate {
                    server: server.to_owned(),
                    message: error.to_string(),
                };
            }
            message = error.to_string();
            // The source of an I/O error skips the error that it contains.
            let inner = error.downcast_ref().and_then(io::Error::get_ref);
            current = match inner {
                Some(inner) => Some(inner),
                None => error.source(),
            };
        }
        Self::Unreachable {
            server: server.to_owned(),
            message,
        }
    }

    /// Returns whether a failed request can have reached the API server.
    pub(crate) fn has_arrived(error: &kube::Error) -> bool {
        let error = match error {
            kube::Error::Service(error) => &**error,
            kube::Error::HyperError(_) => return true,
            _ => return false,
        };
        let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(error) = current {
            // The app sends no request without the credentials.
            if error.is::<ProtectedRequest>() || error.is::<AuthError>() {
                return false;
            }
            if let Some(error) = error.downcast_ref::<hyper_util::client::legacy::Error>() {
                return !error.is_connect();
            }
            current = error.source();
        }
        true
    }

    /// Explains an error of the kube crate. The function names every variant that
    /// can contain a response or a credential, and drops the content.
    pub(crate) fn from_kube(error: kube::Error, server: &str) -> Self {
        match error {
            kube::Error::Api(status) => Self::from_status(&status),
            kube::Error::Service(error) => {
                if let Some(ProtectedRequest(context)) = error.downcast_ref() {
                    return Self::Protected(context.clone());
                }
                match error.downcast::<AuthError>() {
                    Ok(error) => Self::from_auth(*error),
                    Err(error) => Self::from_transport(&*error, server),
                }
            }
            kube::Error::HyperError(error) => Self::from_transport(&error, server),
            kube::Error::UpgradeConnection(error) => Self::Rejected {
                code: 0,
                message: format!("the connection cannot carry a stream ({error})"),
            },
            kube::Error::RustlsTls(error) => Self::Certificate {
                server: server.to_owned(),
                message: error.to_string(),
            },
            kube::Error::Auth(error) => Self::from_auth(error),
            kube::Error::HttpError(_) => {
                Self::NotPossible("The request contains characters that are not valid".to_owned())
            }
            _ => Self::UnknownResponse("the request".to_owned()),
        }
    }

    fn from_auth(error: AuthError) -> Self {
        Self::NotPossible(match error {
            AuthError::ReadTokenFile(error, path) => {
                format!("The token file {} cannot be read: {error}", path.display())
            }
            _ => "The credentials in the kubeconfig are not valid".to_owned(),
        })
    }
}

impl From<ProtectedRequest> for Error {
    fn from(ProtectedRequest(context): ProtectedRequest) -> Self {
        Self::Protected(context)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Returns a pause for a sentence.
fn in_words(pause: Option<Duration>) -> String {
    match pause.map(|pause| pause.as_secs()) {
        None | Some(0) => "some time".to_owned(),
        Some(1) => "1 second".to_owned(),
        Some(seconds) if seconds < LONG_PAUSE.as_secs() => format!("{seconds} seconds"),
        Some(seconds) => format!("{} minutes", seconds.div_ceil(60)),
    }
}

fn with_causes(message: String, status: &Status) -> String {
    let causes = status.details.iter().flat_map(|details| &details.causes);
    causes.fold(message, |message, cause| {
        format!("{message} {}", cause.message)
    })
}

fn field_conflicts(status: &Status) -> Vec<FieldConflict> {
    let causes = status.details.iter().flat_map(|details| &details.causes);
    causes
        .filter(|cause| cause.reason == CAUSE_FIELD_MANAGER)
        .map(|cause| FieldConflict {
            field: cause.field.clone(),
            // The message is `conflict with "manager" using apps/v1`.
            manager: cause.message.split('"').nth(1).map(str::to_owned),
        })
        .collect()
}

/// Returns the start of a text from an unknown program.
fn excerpt(text: &str) -> String {
    text.trim().chars().take(LONGEST_EXCERPT).collect()
}

/// Returns an error for an answer without the expected content.
pub(crate) fn missing(value: &Value, content: &str) -> Error {
    let kind = value["kind"].as_str().unwrap_or("an object");
    Error::UnknownResponse(format!("{kind} without {content}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rejected(code: u16, status: &Value) -> Error {
        Error::from_response(
            StatusCode::from_u16(code).unwrap(),
            status.to_string().as_bytes(),
        )
    }

    #[test]
    fn a_status_keeps_its_explanation() {
        let status = |message: &str| json!({"kind": "Status", "message": message});
        assert_eq!(rejected(401, &status("Unauthorized")), Error::Unauthorized);
        assert_eq!(
            rejected(403, &status("pods is forbidden")),
            Error::Forbidden("pods is forbidden".to_owned())
        );
        assert_eq!(
            rejected(404, &status("pods \"a\" not found")),
            Error::NotFound("pods \"a\" not found".to_owned())
        );
        assert!(rejected(410, &status("too old resource version")).is_expired());
        assert!(rejected(405, &status("watch is not supported")).is_unsupported());
    }

    #[test]
    fn a_nested_certificate_error_has_its_own_message() {
        let cause = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let error = io::Error::other(io::Error::other(cause));
        assert!(matches!(
            Error::from_transport(&error, "https://example.com"),
            Error::Certificate { message, .. } if message.contains("UnknownIssuer")
        ));
        let error = io::Error::other(io::Error::from(io::ErrorKind::ConnectionRefused));
        assert!(matches!(
            Error::from_transport(&error, "https://example.com"),
            Error::Unreachable { message, .. } if message == "connection refused"
        ));
    }

    #[test]
    fn a_conflict_names_the_fields_and_their_managers() {
        let error = rejected(
            409,
            &json!({
                "kind": "Status",
                "reason": "Conflict",
                "message": "Apply failed with 1 conflict",
                "details": {"causes": [{
                    "reason": "FieldManagerConflict",
                    "message": "conflict with \"kube-controller-manager\" using apps/v1",
                    "field": ".spec.replicas",
                }]},
            }),
        );
        let Error::Conflict { fields, .. } = error else {
            panic!("{error}");
        };
        assert_eq!(
            fields,
            [FieldConflict {
                field: ".spec.replicas".to_owned(),
                manager: Some("kube-controller-manager".to_owned()),
            }]
        );
        let exists = json!({"reason": "AlreadyExists", "message": "pods \"a\" already exists"});
        assert!(matches!(
            rejected(409, &exists),
            Error::Rejected { code: 409, .. }
        ));
    }

    #[test]
    fn the_answer_of_a_proxy_is_short() {
        let page = "<html>".repeat(1000);
        let error = Error::from_response(StatusCode::BAD_GATEWAY, page.as_bytes());
        let Error::Rejected { code, message } = error else {
            panic!("{error}");
        };
        assert_eq!(code, 502);
        assert!(message.len() < 400, "{message}");
    }

    #[test]
    fn a_busy_provider_requests_a_pause() {
        for (pause, text) in [
            (None, "some time"),
            (Some(0), "some time"),
            (Some(1), "1 second"),
            (Some(119), "119 seconds"),
            (Some(121), "3 minutes"),
        ] {
            assert_eq!(in_words(pause.map(Duration::from_secs)), text);
        }
    }

    #[test]
    fn the_debug_output_hides_the_messages_of_programs() {
        let error = Error::Authentication {
            program: "aws".to_owned(),
            message: ProgramMessage("the token is hunter2".to_owned()),
        };
        assert!(error.to_string().contains("hunter2"));
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
