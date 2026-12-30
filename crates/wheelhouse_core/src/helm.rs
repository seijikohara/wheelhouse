//! Reads the releases of Helm, and runs its commands.

use std::{collections::HashMap, fmt, io::Read as _};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use jiff::Timestamp;
use serde_json::Value;

use crate::{
    Context, Error, ShellEnvironment,
    connection::Connection,
    control::record_change,
    object::{Object, read_time, to_yaml},
    process,
    resource::{ObjectRef, ResourceType},
    watch::{Namespaces, Objects, Query, list},
};

/// The labels of the secrets with the releases.
const RELEASES: &str = "owner=helm";
const NAME_LABEL: &str = "name";
const REVISION_LABEL: &str = "version";
/// The number of releases that the crate reads at the same time.
const PARALLEL_READS: usize = 8;
/// The state of a release that the crate cannot use. Helm has no state with this name.
const UNREADABLE: &str = "unreadable";
/// The longest name of a release that Helm accepts, in characters.
const LONGEST_NAME: usize = 53;
/// The longest name of a namespace, in characters.
const LONGEST_NAMESPACE: usize = 63;
/// The first bytes of a compressed release. Old versions of Helm did not compress.
const GZIP: [u8; 3] = [0x1f, 0x8b, 0x08];
/// The largest release after the decompression, in bytes. A secret has at most
/// 1 MiB, but a damaged one could grow without a limit.
const LARGEST_RELEASE: u64 = 64 << 20;
const PROGRAM: &str = "helm";
const HINT: &str = "Install it with `brew install helm`";

/// A revision of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The name.
    pub name: String,
    /// The namespace.
    pub namespace: String,
    /// The number of the revision. The newest revision has the highest number.
    pub revision: u32,
    /// The state, such as `deployed` or `failed`.
    pub status: String,
    /// The name of the chart.
    pub chart: String,
    /// The version of the chart.
    pub chart_version: String,
    /// The version of the program in the chart.
    pub app_version: Option<String>,
    /// The explanation of the last change.
    pub description: String,
    /// The time of the last change.
    pub updated_at: Option<Timestamp>,
    /// The identifier of the secret with the revision. Another release with the same
    /// name has another one.
    pub uid: String,
    /// The reason why the crate does not read or change the release. Everybody who can
    /// write secrets can write a wrong name into a release. The state of such a release
    /// is `unreadable`.
    pub problem: Option<String>,
}

/// The content of a release. The debug output contains only the release, because
/// the values and the manifest can contain secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct ReleaseContent {
    /// The release.
    pub release: Release,
    /// The values that the user gave, as YAML.
    pub values: String,
    /// The values of the chart, as YAML. The values of the user replace them.
    pub chart_values: String,
    /// The objects that Helm created, as YAML.
    pub manifest: String,
    /// The notes of the chart for the user.
    pub notes: String,
}

impl fmt::Debug for ReleaseContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReleaseContent")
            .field("release", &self.release)
            .finish_non_exhaustive()
    }
}

/// Reads the newest revision of all releases, in the order of their names.
pub(crate) async fn releases(
    connection: &Connection,
    namespaces: &Namespaces,
) -> Result<Vec<Release>, Error> {
    let resource = ResourceType::secrets();
    let query = Query {
        namespaces: namespaces.clone(),
        ..Query::default()
    };
    // A release can have several large revisions, but the labels are small.
    let format = Objects::metadata_of(&resource);
    let secrets = list(connection, &format, &resource, &query.with_labels(RELEASES)).await?;
    let mut newest: HashMap<(String, String), (u32, String)> = HashMap::new();
    for secret in &secrets {
        let labels = secret.labels();
        let (Some(name), Some(revision)) = (labels.get(NAME_LABEL), labels.get(REVISION_LABEL))
        else {
            continue;
        };
        let namespace = secret.namespace().unwrap_or_default().to_owned();
        let revision = (
            revision.parse().unwrap_or_default(),
            secret.name().to_owned(),
        );
        let entry = newest.entry((namespace, (*name).to_owned())).or_default();
        if revision > *entry {
            *entry = revision;
        }
    }
    let mut releases: Vec<Release> = stream::iter(newest)
        .map(|((namespace, _), (_, secret))| async move {
            let secret = ObjectRef::new(ResourceType::secrets(), Some(&namespace), &secret);
            match connection.object(&secret).await {
                Ok(secret) => Ok(Some(read(&secret))),
                // Somebody deleted the release after the list.
                Err(Error::NotFound(_)) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .buffer_unordered(PARALLEL_READS)
        .try_filter_map(async |release| Ok(release))
        .try_collect()
        .await?;
    releases.sort_by(|a, b| (&a.name, &a.namespace).cmp(&(&b.name, &b.namespace)));
    Ok(releases)
}

/// Reads all revisions of a release. The newest one is first.
pub(crate) async fn history(
    connection: &Connection,
    namespace: &str,
    name: &str,
) -> Result<Vec<Release>, Error> {
    let resource = ResourceType::secrets();
    let labels = format!("{RELEASES},{NAME_LABEL}={name}");
    let query = Query::namespace(namespace).with_labels(labels);
    let secrets = list(connection, &Objects::of(&resource), &resource, &query).await?;
    let mut releases: Vec<Release> = secrets.iter().map(read).collect();
    releases.sort_by_key(|release| std::cmp::Reverse(release.revision));
    Ok(releases)
}

/// Reads the content of a revision.
pub(crate) async fn content(
    connection: &Connection,
    release: &Release,
) -> Result<ReleaseContent, Error> {
    let secret = connection.object(&place(release)).await?;
    let content = decode(&secret)?;
    let release = read(&secret);
    if let Some(problem) = release.problem {
        return Err(Error::NotPossible(problem));
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let yaml = |value: &Value| match value {
        Value::Null => String::new(),
        value => to_yaml(value),
    };
    Ok(ReleaseContent {
        release,
        values: yaml(&content["config"]),
        chart_values: yaml(&content["chart"]["values"]),
        manifest: text(&content["manifest"]),
        notes: text(&content["info"]["notes"]),
    })
}

/// Returns the name that Helm gives to the secret of a revision.
fn secret_name(name: &str, revision: u32) -> String {
    format!("sh.helm.release.v1.{name}.v{revision}")
}

/// Returns the secret of a revision.
fn place(release: &Release) -> ObjectRef {
    let name = secret_name(&release.name, release.revision);
    ObjectRef::new(ResourceType::secrets(), Some(&release.namespace), &name)
}

/// Fails if a release is not the one that the user saw, or if its content names
/// another release.
async fn check(connection: &Connection, release: &Release) -> Result<(), Error> {
    if let Some(problem) = &release.problem {
        return Err(Error::NotPossible(problem.clone()));
    }
    let (name, revision) = (&release.name, release.revision);
    let secret = match connection.object(&place(release)).await {
        Err(Error::NotFound(_)) => {
            return Err(Error::Outdated(format!(
                "The revision {revision} of the release {name:?} disappeared after your review"
            )));
        }
        secret => secret?,
    };
    if secret.uid() != release.uid {
        return Err(Error::Outdated(format!(
            "Another release has the name {name:?} now"
        )));
    }
    read(&secret)
        .problem
        .map_or(Ok(()), |problem| Err(Error::NotPossible(problem)))
}

/// Returns whether a name has the form that Helm and Kubernetes accept.
fn is_dns_name(name: &str, longest: usize) -> bool {
    let is_edge = |byte: Option<&u8>| {
        byte.is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    };
    let is_label = |label: &str| {
        let bytes = label.as_bytes();
        let is_valid = |byte: &u8| is_edge(Some(byte)) || *byte == b'-';
        is_edge(bytes.first()) && is_edge(bytes.last()) && bytes.iter().all(is_valid)
    };
    name.len() <= longest && name.split('.').all(is_label)
}

/// Reads the release in a secret. The metadata of the secret must match the content,
/// because `helm` finds a release by its metadata.
fn read(secret: &Object) -> Release {
    let labels = secret.labels();
    let name = labels.get(NAME_LABEL).copied().unwrap_or_default();
    let revision = labels
        .get(REVISION_LABEL)
        .and_then(|text| text.parse().ok());
    let revision = revision.unwrap_or_default();
    let namespace = secret.namespace().unwrap_or_default();
    let problem = match decode(secret) {
        Err(error) => error.to_string(),
        Ok(content) => {
            let release = read_release(&content, secret.uid());
            let is_same = (&*release.name, &*release.namespace) == (name, namespace)
                && release.revision == revision
                && secret.name() == secret_name(name, revision);
            if is_same
                && is_dns_name(name, LONGEST_NAME)
                && is_dns_name(namespace, LONGEST_NAMESPACE)
            {
                return release;
            }
            format!(
                "The secret {:?} contains another release than its labels name. Find out who \
                 created it",
                secret.name()
            )
        }
    };
    Release {
        name: name.to_owned(),
        namespace: namespace.to_owned(),
        revision,
        status: UNREADABLE.to_owned(),
        description: problem.clone(),
        problem: Some(problem),
        ..read_release(&Value::Null, secret.uid())
    }
}

/// Decodes the release in a secret.
fn decode(secret: &Object) -> Result<Value, Error> {
    let error = || Error::UnknownResponse(format!("the Helm release in {:?}", secret.name()));
    let values = secret.values();
    let encoded = values.get("release").ok_or_else(error)?;
    let mut content = STANDARD.decode(encoded.as_bytes()).map_err(|_| error())?;
    if content.starts_with(&GZIP) {
        let mut decompressed = Vec::new();
        GzDecoder::new(&*content)
            .take(LARGEST_RELEASE)
            .read_to_end(&mut decompressed)
            .map_err(|_| error())?;
        content = decompressed;
    }
    // The error of the parser could quote the release.
    serde_json::from_slice(&content).map_err(|_| error())
}

fn read_release(content: &Value, uid: &str) -> Release {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let (info, chart) = (&content["info"], &content["chart"]["metadata"]);
    Release {
        name: text(&content["name"]),
        namespace: text(&content["namespace"]),
        revision: content["version"]
            .as_u64()
            .and_then(|revision| revision.try_into().ok())
            .unwrap_or_default(),
        status: text(&info["status"]),
        chart: text(&chart["name"]),
        chart_version: text(&chart["version"]),
        app_version: chart["appVersion"].as_str().map(str::to_owned),
        description: text(&info["description"]),
        updated_at: read_time(&info["last_deployed"]),
        uid: uid.to_owned(),
        problem: None,
    }
}

/// Returns whether the user installed Helm.
pub(crate) fn is_installed(environment: &ShellEnvironment) -> bool {
    environment.find(PROGRAM).is_some()
}

/// A change that only the command `helm` can make.
#[derive(Clone, Copy)]
pub(crate) enum Command<'a> {
    /// Returns to the revision.
    RollBack(&'a Release),
    /// Deletes the release together with its objects.
    Uninstall(&'a Release),
}

impl Command<'_> {
    /// Runs the command. The caller must check the protection of the context.
    pub async fn run(
        self,
        connection: &Connection,
        environment: &ShellEnvironment,
        context: &Context,
    ) -> Result<(), Error> {
        let (verb, release, revision) = match self {
            Self::RollBack(release) => ("rollback", release, Some(release.revision.to_string())),
            Self::Uninstall(release) => ("uninstall", release, None),
        };
        check(connection, release).await?;
        // A name after the two hyphens is never an option.
        let mut arguments = vec![
            verb.to_owned(),
            format!("--namespace={}", release.namespace),
            format!("--kube-context={}", context.name),
            "--".to_owned(),
            release.name.clone(),
        ];
        arguments.extend(revision);
        let variables = [("KUBECONFIG", context.source.variable()?)];
        record_change();
        let finished = process::run(environment, PROGRAM, HINT, &arguments, variables).await?;
        if finished.status.success() {
            return Ok(());
        }
        Err(Error::Command {
            command: format!("{PROGRAM} {}", arguments.join(" ")),
            message: finished.message,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::{Compression, write::GzEncoder};
    use serde_json::json;

    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;
    use crate::{
        Control,
        testing::{FakeServer, write_context},
    };

    fn secret(release: &[u8]) -> Object {
        let release = STANDARD.encode(STANDARD.encode(release));
        Object::new(json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {
                "name": "sh.helm.release.v1.demo.v2", "namespace": "shop", "uid": "1",
                "labels": {"name": "demo", "version": "2", "owner": "helm"},
            },
            "data": {"release": release},
        }))
        .unwrap()
    }

    fn release(name: &str, namespace: &str, revision: u32) -> Value {
        json!({
            "name": name, "namespace": namespace, "version": revision,
            "info": {"status": "deployed"}, "chart": {"metadata": {"name": "web"}},
        })
    }

    #[test]
    fn a_release_must_match_its_secret() {
        let read = |content: &Value| read(&secret(content.to_string().as_bytes()));
        assert_eq!(read(&release("demo", "shop", 2)).problem, None);
        for forged in [
            release("--post-renderer=/tmp/a", "shop", 2),
            release("other", "shop", 2),
            release("demo", "kube-system", 2),
            release("demo", "shop", 3),
            json!({}),
        ] {
            let release = read(&forged);
            // The metadata decides the place in the list.
            assert_eq!((&*release.name, &*release.namespace), ("demo", "shop"));
            assert_eq!((release.revision, &*release.status), (2, UNREADABLE));
            let problem = release.problem.unwrap();
            assert!(problem.contains("sh.helm.release.v1.demo.v2"), "{problem}");
        }
        let damaged = super::read(&secret(b"password: hunter2"));
        assert!(!damaged.problem.unwrap().contains("hunter2"));
    }

    #[test]
    fn a_name_has_the_form_of_a_dns_name() {
        for name in ["a", "demo", "my-app.v2", &"a".repeat(LONGEST_NAME)] {
            assert!(is_dns_name(name, LONGEST_NAME), "{name}");
        }
        for name in [
            "",
            "-a",
            "--a",
            "a-",
            "a..b",
            ".a",
            "A",
            "a b",
            "a;b",
            "$(a)",
            "a/b",
            &"a".repeat(LONGEST_NAME + 1),
        ] {
            assert!(!is_dns_name(name, LONGEST_NAME), "{name}");
        }
    }

    #[test]
    fn helm_reads_the_names_as_values() {
        let content = std::sync::Arc::new(std::sync::Mutex::new(release("demo", "shop", 2)));
        let server = FakeServer::start({
            let content = content.clone();
            move |_, answer| {
                let content = content.lock().unwrap().to_string();
                answer.json(200, secret(content.as_bytes()).json());
            }
        });
        let program = server.folder.path().join(PROGRAM);
        fs::write(&program, "#!/bin/sh\necho \"$@\" >&2\nexit 1\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let cluster = server.connect();
        let control = Control::default();
        let demo = read(&secret(content.lock().unwrap().to_string().as_bytes()));
        for (result, expected) in [
            (
                cluster.roll_back_release(&demo, &control),
                "rollback --namespace=shop --kube-context=test -- demo 2",
            ),
            (
                cluster.uninstall_release(&demo, &control),
                "uninstall --namespace=shop --kube-context=test -- demo",
            ),
        ] {
            let Err(Error::Command { command, message }) = result else {
                panic!("{result:?}");
            };
            assert_eq!(message.as_str(), expected);
            assert_eq!(command, format!("helm {expected}"));
        }

        // `helm` reads the kubeconfig again, and could change another cluster.
        let elsewhere = "http://127.0.0.1:1";
        write_context(server.folder.path(), elsewhere, &json!({}));
        let error = cluster.uninstall_release(&demo, &control);
        assert!(
            matches!(error, Err(Error::ServerChanged { .. })),
            "{error:?}"
        );
        write_context(server.folder.path(), &server.address, &json!({}));

        // Another release has the name now.
        let old = Release {
            uid: "0".to_owned(),
            ..demo.clone()
        };
        let error = cluster.uninstall_release(&old, &control);
        assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
        // Somebody changed the secret after the list.
        *content.lock().unwrap() = release("--debug", "shop", 2);
        let error = cluster.uninstall_release(&demo, &control);
        assert!(matches!(error, Err(Error::NotPossible(_))), "{error:?}");
        // The list already showed the problem.
        let forged = read(&secret(content.lock().unwrap().to_string().as_bytes()));
        let error = cluster.roll_back_release(&forged, &control);
        assert!(matches!(error, Err(Error::NotPossible(_))), "{error:?}");
    }

    #[test]
    fn reads_compressed_and_old_releases() {
        let release = json!({
            "name": "demo", "namespace": "shop", "version": 2,
            "info": {"status": "deployed", "last_deployed": "2026-12-31T00:40:34.09+09:00"},
            "chart": {"metadata": {"name": "web", "version": "1.2.3", "appVersion": "4.5"}},
        });
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        write!(encoder, "{release}").unwrap();
        for content in [encoder.finish().unwrap(), release.to_string().into_bytes()] {
            let release = read(&secret(&content));
            assert_eq!(release.problem, None);
            assert_eq!((&*release.name, release.revision), ("demo", 2));
            assert_eq!((&*release.chart, &*release.chart_version), ("web", "1.2.3"));
            assert_eq!(release.updated_at, "2026-12-30T15:40:34.09Z".parse().ok());
        }
    }

    #[test]
    fn a_damaged_release_is_an_error_without_its_content() {
        for content in [&b"password: hunter2"[..], &[0x1f, 0x8b, 0x08, 0]] {
            let error = decode(&secret(content)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "The cluster returned an unknown answer for the Helm release in \
                 \"sh.helm.release.v1.demo.v2\""
            );
        }
    }
}
