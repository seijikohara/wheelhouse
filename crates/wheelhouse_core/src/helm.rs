//! Reads the releases of Helm, and runs its commands.

mod folder;
mod upgrade;

use std::{collections::HashMap, ffi::OsString, fmt, io::Read as _, path::Path, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use futures_util::{StreamExt as _, TryStreamExt as _, future::try_join, stream};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::{
    Context, Control, Error, ShellEnvironment,
    connection::Connection,
    object::{Object, read_time, to_yaml},
    oidc::{IdToken, Life},
    process::{self, Finished, Running},
    resource::{ObjectRef, ResourceType},
    watch::{Namespaces, Objects, Query, list},
};

pub use upgrade::{ChartLocation, ReleaseUpgrade, ReviewedUpgrade};
pub(crate) use upgrade::{prepare_upgrade, preview};

/// The labels of the objects with the releases.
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
/// The largest release after the decompression, in bytes. An object has at most
/// 1 MiB, but a damaged one could grow without a limit.
const LARGEST_RELEASE: u64 = 64 << 20;
const PROGRAM: &str = "helm";
const HINT: &str = "Install it with `brew install helm`";

/// The variable that tells Helm where the releases are.
const DRIVER_VARIABLE: &str = "HELM_DRIVER";
/// The variable with a token for the API server. macOS shows the arguments of a program to
/// all users, but not its variables.
const TOKEN_VARIABLE: &str = "HELM_KUBETOKEN";
/// The shortest life of the token at the start of a review. `helm` cannot renew the token, and
/// can need some minutes to read a chart.
const REVIEW_LIFE: SignedDuration = SignedDuration::from_mins(5);
/// The life of the token that is sufficient for a change without a question. By default, `helm`
/// waits for each hook of a chart for at most 5 minutes, and a change can have several hooks.
const CHANGE_LIFE: SignedDuration = SignedDuration::from_mins(15);
/// The working folder of `helm`. macOS keeps the folder empty. In another folder, some
/// versions of Helm prefer a local folder with the name of the chart to the repository.
const FOLDER: &str = "/var/empty";
/// The time that `helm` has to store the state of a release after the user stopped an upgrade.
/// Without the state, Helm refuses the next upgrade of the release. The other commands of Helm
/// do not store a state after a stop.
pub const HELM_STOP_TIME: Duration = Duration::from_secs(10);

/// The type of the objects in which Helm stores a release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReleaseStore {
    /// The default of Helm.
    #[default]
    Secrets,
    /// The user selected the driver `configmap`.
    ConfigMaps,
}

impl ReleaseStore {
    /// Returns the value of `HELM_DRIVER` for the store.
    pub fn driver(self) -> &'static str {
        match self {
            Self::Secrets => "secret",
            Self::ConfigMaps => "configmap",
        }
    }

    fn resource(self) -> ResourceType {
        match self {
            Self::Secrets => ResourceType::secrets(),
            Self::ConfigMaps => ResourceType::config_maps(),
        }
    }

    /// Returns the store that contains an object.
    fn of(object: &Object) -> Self {
        if object.kind() == "ConfigMap" {
            Self::ConfigMaps
        } else {
            Self::Secrets
        }
    }
}

/// The releases of some namespaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Releases {
    /// The newest revision of each release, in the order of the names.
    pub releases: Vec<Release>,
    /// The store that the user cannot read, with the reason. Releases can be missing.
    pub hidden: Option<(ReleaseStore, Error)>,
}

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
    /// The type of the object with the revision.
    pub store: ReleaseStore,
    /// The identifier of the object with the revision. Another release with the same
    /// name has another one.
    pub uid: String,
    /// The reason why the crate does not read or change the release. Everybody who can
    /// write these objects can write a wrong name into a release. The state of such a
    /// release is `unreadable`.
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

/// Reads the newest revision of all releases. Fails if both stores are not readable, or
/// if one of them has another problem than a missing permission.
pub(crate) async fn releases(
    connection: &Connection,
    namespaces: &Namespaces,
) -> Result<Releases, Error> {
    let read = |store| async move {
        match releases_in(connection, namespaces, store).await {
            Err(error @ Error::Forbidden(_)) => Ok(Err((store, error))),
            result => result.map(Ok),
        }
    };
    let (secrets, config_maps) =
        try_join(read(ReleaseStore::Secrets), read(ReleaseStore::ConfigMaps)).await?;
    let (mut releases, hidden) = match (secrets, config_maps) {
        (Err((_, error)), Err(_)) => return Err(error),
        (Err(hidden), Ok(releases)) | (Ok(releases), Err(hidden)) => (releases, Some(hidden)),
        (Ok(secrets), Ok(config_maps)) => ([secrets, config_maps].concat(), None),
    };
    let key = |release: &Release| {
        let (name, namespace) = (release.name.clone(), release.namespace.clone());
        (name, namespace, release.store)
    };
    releases.sort_by_key(key);
    Ok(Releases { releases, hidden })
}

async fn releases_in(
    connection: &Connection,
    namespaces: &Namespaces,
    store: ReleaseStore,
) -> Result<Vec<Release>, Error> {
    let resource = store.resource();
    let query = Query {
        namespaces: namespaces.clone(),
        ..Query::default()
    };
    // A release can have several large revisions, but the labels are small.
    let format = Objects::metadata_of(&resource);
    let objects = list(connection, &format, &resource, &query.with_labels(RELEASES)).await?;
    let mut newest: HashMap<(String, String), (u32, String)> = HashMap::new();
    for object in &objects {
        let labels = object.labels();
        let (Some(name), Some(revision)) = (labels.get(NAME_LABEL), labels.get(REVISION_LABEL))
        else {
            continue;
        };
        let namespace = object.namespace().unwrap_or_default().to_owned();
        let revision = (
            revision.parse().unwrap_or_default(),
            object.name().to_owned(),
        );
        let entry = newest.entry((namespace, (*name).to_owned())).or_default();
        if revision > *entry {
            *entry = revision;
        }
    }
    stream::iter(newest)
        .map(|((namespace, _), (_, name))| async move {
            let place = ObjectRef::new(store.resource(), Some(&namespace), &name);
            match connection.object(&place).await {
                Ok(object) => Ok(Some(read(&object))),
                // Somebody deleted the release after the list.
                Err(Error::NotFound(_)) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .buffer_unordered(PARALLEL_READS)
        .try_filter_map(async |release| Ok(release))
        .try_collect()
        .await
}

/// Reads all revisions of a release. The newest one is first.
pub(crate) async fn history(
    connection: &Connection,
    release: &Release,
) -> Result<Vec<Release>, Error> {
    let resource = release.store.resource();
    let labels = format!("{RELEASES},{NAME_LABEL}={}", release.name);
    let query = Query::namespace(&*release.namespace).with_labels(labels);
    let objects = list(connection, &Objects::of(&resource), &resource, &query).await?;
    let mut releases: Vec<Release> = objects.iter().map(read).collect();
    releases.sort_by_key(|release| std::cmp::Reverse(release.revision));
    Ok(releases)
}

/// Reads the content of a revision.
pub(crate) async fn content(
    connection: &Connection,
    release: &Release,
) -> Result<ReleaseContent, Error> {
    let object = connection.object(&place(release)).await?;
    let content = decode(&object)?;
    let release = read(&object);
    if let Some(problem) = release.problem {
        return Err(Error::NotPossible(problem));
    }
    Ok(read_content(&content, release))
}

fn read_content(content: &Value, release: Release) -> ReleaseContent {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let yaml = |value: &Value| match value {
        Value::Null => String::new(),
        value => to_yaml(value),
    };
    ReleaseContent {
        release,
        values: yaml(&content["config"]),
        chart_values: yaml(&content["chart"]["values"]),
        manifest: text(&content["manifest"]),
        notes: text(&content["info"]["notes"]),
    }
}

/// Returns the name that Helm gives to the object of a revision.
fn object_name(name: &str, revision: u32) -> String {
    format!("sh.helm.release.v1.{name}.v{revision}")
}

/// Returns the object of a revision.
fn place(release: &Release) -> ObjectRef {
    let name = object_name(&release.name, release.revision);
    ObjectRef::new(release.store.resource(), Some(&release.namespace), &name)
}

/// Fails if a release is not the one that the user saw, or if its content names
/// another release.
async fn check(connection: &Connection, release: &Release) -> Result<(), Error> {
    if let Some(problem) = &release.problem {
        return Err(Error::NotPossible(problem.clone()));
    }
    let (name, revision) = (&release.name, release.revision);
    let object = match connection.object(&place(release)).await {
        Err(Error::NotFound(_)) => {
            return Err(Error::Outdated(format!(
                "The revision {revision} of the release {name:?} disappeared after your review"
            )));
        }
        object => object?,
    };
    if object.uid() != release.uid {
        return Err(Error::Outdated(format!(
            "Another release has the name {name:?} now"
        )));
    }
    read(&object)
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

/// Reads the release in an object. The metadata of the object must match the content,
/// because `helm` finds a release by its metadata.
fn read(object: &Object) -> Release {
    let labels = object.labels();
    let name = labels.get(NAME_LABEL).copied().unwrap_or_default();
    let revision = labels
        .get(REVISION_LABEL)
        .and_then(|text| text.parse().ok());
    let revision = revision.unwrap_or_default();
    let namespace = object.namespace().unwrap_or_default();
    let problem = match decode(object) {
        Err(error) => error.to_string(),
        Ok(content) => {
            let release = read_release(&content, ReleaseStore::of(object), object.uid());
            let is_same = (&*release.name, &*release.namespace) == (name, namespace)
                && release.revision == revision
                && object.name() == object_name(name, revision);
            if is_same
                && is_dns_name(name, LONGEST_NAME)
                && is_dns_name(namespace, LONGEST_NAMESPACE)
            {
                return release;
            }
            format!(
                "The {} {:?} contains another release than its labels name. Find out who \
                 created it",
                object.kind(),
                object.name()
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
        ..read_release(&Value::Null, ReleaseStore::of(object), object.uid())
    }
}

/// Decodes the release in an object.
fn decode(object: &Object) -> Result<Value, Error> {
    let error = || Error::UnknownResponse(format!("the Helm release in {:?}", object.name()));
    let values = object.values();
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

fn read_release(content: &Value, store: ReleaseStore, uid: &str) -> Release {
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
        store,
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

impl<'a> Command<'a> {
    /// Prepares the command. The caller must check the protection of the context. See
    /// [`change_token`] for `accepted_end`.
    pub async fn prepare(
        self,
        connection: &Connection,
        context: &Context,
        accepted_end: Option<Timestamp>,
    ) -> Result<Program<'a>, Error> {
        let (verb, release, revision) = match self {
            Self::RollBack(release) => ("rollback", release, Some(release.revision.to_string())),
            Self::Uninstall(release) => ("uninstall", release, None),
        };
        check(connection, release).await?;
        let token = change_token(connection, accepted_end).await?;
        let call = Call {
            verb,
            release,
            options: Vec::new(),
            operands: revision.into_iter().collect(),
            input: None,
        };
        call.prepare(context, token)
    }
}

/// Renews the token of the user for a change. `None` means that `helm` finds its credentials
/// in the kubeconfig.
///
/// Fails if the token ends soon. `accepted_end` is the end that the user accepted after the
/// failure.
async fn change_token(
    connection: &Connection,
    accepted_end: Option<Timestamp>,
) -> Result<Option<IdToken>, Error> {
    let token = connection.program_token(Life::Longest).await?;
    if let Some(token) = token.as_ref().filter(|token| !token.lasts(CHANGE_LIFE))
        && accepted_end.is_none_or(|accepted| token.lifetime.expires_at < accepted)
    {
        return Err(Error::SignInEnds(token.lifetime.expires_at));
    }
    Ok(token)
}

/// A call of the program `helm` for a release.
struct Call<'a> {
    verb: &'static str,
    release: &'a Release,
    options: Vec<String>,
    /// The words after the name of the release.
    operands: Vec<String>,
    /// The text for the standard input.
    input: Option<&'a str>,
}

impl<'a> Call<'a> {
    /// Returns the program with its arguments and its variables.
    fn prepare(self, context: &Context, token: Option<IdToken>) -> Result<Program<'a>, Error> {
        let release = self.release;
        let mut arguments = vec![
            self.verb.to_owned(),
            format!("--namespace={}", release.namespace),
            format!("--kube-context={}", context.name),
        ];
        arguments.extend(self.options);
        // A name after the two hyphens is never an option.
        arguments.extend(["--".to_owned(), release.name.clone()]);
        arguments.extend(self.operands);
        let mut variables = vec![
            ("KUBECONFIG", context.source.variable()?),
            // The login shell of the user can select another driver.
            (DRIVER_VARIABLE, release.store.driver().into()),
        ];
        // The app can have used the refresh token in the kubeconfig. With a token, `helm`
        // does not send the refresh token again.
        let token = token.map(|token| token.text);
        variables.extend(token.clone().map(|token| (TOKEN_VARIABLE, token.into())));
        Ok(Program {
            arguments,
            variables,
            input: self.input,
            token,
        })
    }
}

/// The program `helm` before its start. The type has no debug output, because the variables
/// and the input can contain secrets.
pub(crate) struct Program<'a> {
    arguments: Vec<String>,
    variables: Vec<(&'static str, OsString)>,
    input: Option<&'a str>,
    /// The token in the variables.
    token: Option<String>,
}

impl Program<'_> {
    /// Runs the program, and returns its output. The output can contain secrets. The
    /// program ends at once if the caller drops the future.
    async fn run(self, environment: &ShellEnvironment) -> Result<Vec<u8>, Error> {
        let running = self.start(environment)?;
        let finished = running.finish(self.input).await?;
        self.read(finished)
    }

    /// Runs the program for a change. After a cancellation, an upgrade has [`HELM_STOP_TIME`]
    /// to store the state of the release. The other commands end at once.
    pub async fn perform(
        self,
        environment: &ShellEnvironment,
        control: &Control,
    ) -> Result<(), Error> {
        if control.is_canceled() {
            return Err(Error::Canceled);
        }
        let running = self.start(environment)?;
        let finished = running.finish_or_stop(self.input, control, HELM_STOP_TIME);
        let result = finished.await.and_then(|finished| self.read(finished));
        match result {
            // The release can contain a part of the change.
            Err(_) if control.is_canceled() => Err(Error::Unconfirmed(Box::new(Error::Canceled))),
            result => result.map(|_| ()),
        }
    }

    fn start(&self, environment: &ShellEnvironment) -> Result<Running, Error> {
        let variables = self.variables.iter().map(|(name, value)| (name, value));
        let folder = Some(Path::new(FOLDER));
        process::start(
            environment,
            PROGRAM,
            HINT,
            &self.arguments,
            variables,
            folder,
        )
    }

    /// Returns the output, or the reason of a failure.
    fn read(&self, finished: Finished) -> Result<Vec<u8>, Error> {
        if finished.status.success() {
            return Ok(finished.output);
        }
        let message = match &self.token {
            Some(token) => finished.message.without(token),
            None => finished.message,
        };
        Err(Error::Command {
            command: format!("{PROGRAM} {}", self.arguments.join(" ")),
            message,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write as _;

    use flate2::{Compression, write::GzEncoder};
    use serde_json::json;

    use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf};

    use super::*;
    use crate::{
        Cluster, KubeconfigSource,
        testing::{FakeServer, environment, write_context},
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

    fn config_map(release: &[u8]) -> Value {
        json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {
                "name": "sh.helm.release.v1.demo.v2", "namespace": "shop", "uid": "2",
                "labels": {"name": "demo", "version": "2", "owner": "helm"},
            },
            "data": {"release": STANDARD.encode(release)},
        })
    }

    /// Creates a program with the name of Helm that runs a script.
    pub(crate) fn write_program(server: &FakeServer, script: &str) {
        let program = server.folder.path().join(PROGRAM);
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub(super) fn release(name: &str, namespace: &str, revision: u32) -> Value {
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
        write_program(&server, "echo \"$@\" >&2\nexit 1");
        let cluster = server.connect();
        let control = Control::default();
        let demo = read(&secret(content.lock().unwrap().to_string().as_bytes()));
        for (result, expected) in [
            (
                cluster.roll_back_release(&demo, None, &control),
                "rollback --namespace=shop --kube-context=test -- demo 2",
            ),
            (
                cluster.uninstall_release(&demo, None, &control),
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
        let error = cluster.uninstall_release(&demo, None, &control);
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
        let error = cluster.uninstall_release(&old, None, &control);
        assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
        // Somebody changed the secret after the list.
        *content.lock().unwrap() = release("--debug", "shop", 2);
        let error = cluster.uninstall_release(&demo, None, &control);
        assert!(matches!(error, Err(Error::NotPossible(_))), "{error:?}");
        // The list already showed the problem.
        let forged = read(&secret(content.lock().unwrap().to_string().as_bytes()));
        let error = cluster.roll_back_release(&forged, None, &control);
        assert!(matches!(error, Err(Error::NotPossible(_))), "{error:?}");
    }

    /// Starts a server with the same release in both stores. The user cannot read the
    /// types in `forbidden`.
    pub(crate) fn server(forbidden: &'static [&'static str]) -> FakeServer {
        FakeServer::start(move |request, answer| {
            let release = release("demo", "shop", 2).to_string();
            let (kind, object) = if request.path.contains("/configmaps") {
                ("configmaps", config_map(release.as_bytes()))
            } else {
                ("secrets", secret(release.as_bytes()).json().clone())
            };
            if forbidden.contains(&kind) {
                let status = json!({
                    "kind": "Status", "apiVersion": "v1", "status": "Failure", "code": 403,
                    "reason": "Forbidden", "message": format!("{kind} is forbidden"),
                });
                answer.json(403, &status);
            } else if request.path.ends_with(kind) {
                let list = json!({
                    "kind": "List", "apiVersion": "v1", "metadata": {}, "items": [object],
                });
                answer.json(200, &list);
            } else {
                answer.json(200, &object);
            }
        })
    }

    #[test]
    fn a_change_uses_the_store_of_the_release() {
        let server = server(&[]);
        write_program(&server, "echo \"$HELM_DRIVER\" >&2\nexit 1");
        let (cluster, control) = (server.connect(), Control::default());
        let found = cluster.releases(&Namespaces::All, &control).unwrap();
        assert_eq!(found.hidden, None);
        let stores = found.releases.iter().map(|release| release.store);
        assert_eq!(
            stores.collect::<Vec<_>>(),
            [ReleaseStore::Secrets, ReleaseStore::ConfigMaps]
        );
        for (release, driver) in found.releases.iter().zip(["secret", "configmap"]) {
            assert_eq!(release.problem, None);
            let history = cluster.release_history(release, &control).unwrap();
            assert_eq!(history, std::slice::from_ref(release));
            let content = cluster.release_content(release, &control).unwrap();
            assert_eq!(content.release, *release);
            for result in [
                cluster.roll_back_release(release, None, &control),
                cluster.uninstall_release(release, None, &control),
            ] {
                let Err(Error::Command { message, .. }) = result else {
                    panic!("{result:?}");
                };
                assert_eq!(message.as_str(), driver);
            }
        }
    }

    #[test]
    fn helm_runs_in_an_empty_folder() {
        let (server, control) = (server(&[]), Control::default());
        write_program(&server, "{ pwd -P; echo \"$KUBECONFIG\"; } >&2\nexit 1");
        write_context(server.folder.path(), &server.address, &json!({}));
        // The login shell can report relative paths.
        let present = std::env::current_dir().unwrap();
        let root: PathBuf = present.components().skip(1).map(|_| "..").collect();
        let folder = root.join(server.folder.path().strip_prefix("/").unwrap());
        let source = KubeconfigSource::file(folder.join("kubeconfig.json"));
        let context = source.contexts().unwrap().remove(0);
        let environment = environment(&folder);
        assert!(environment.find(PROGRAM).unwrap().is_absolute());
        let cluster = Cluster::connect(&context, &environment, false, &control).unwrap();
        let release = cluster.releases(&Namespaces::All, &control).unwrap();
        let result = cluster.uninstall_release(&release.releases[0], None, &control);
        let Err(Error::Command { message, .. }) = result else {
            panic!("{result:?}");
        };
        let (place, kubeconfig) = message.as_str().split_once('\n').unwrap();
        assert_eq!(Path::new(place), fs::canonicalize("/var/empty").unwrap());
        let kubeconfig = Path::new(kubeconfig);
        assert!(
            kubeconfig.is_absolute() && kubeconfig.exists(),
            "{kubeconfig:?}"
        );
    }

    #[test]
    fn one_readable_store_is_enough() {
        let control = Control::default();
        for (forbidden, readable, hidden) in [
            (
                &["secrets"],
                ReleaseStore::ConfigMaps,
                ReleaseStore::Secrets,
            ),
            (
                &["configmaps"],
                ReleaseStore::Secrets,
                ReleaseStore::ConfigMaps,
            ),
        ] {
            let cluster = server(forbidden).connect();
            let found = cluster.releases(&Namespaces::All, &control).unwrap();
            assert_eq!(found.releases.len(), 1);
            assert_eq!(found.releases[0].store, readable);
            let (store, error) = found.hidden.unwrap();
            assert_eq!(store, hidden);
            assert!(matches!(error, Error::Forbidden(_)), "{error:?}");
        }
        let cluster = server(&["secrets", "configmaps"]).connect();
        let error = cluster.releases(&Namespaces::All, &control);
        assert!(matches!(error, Err(Error::Forbidden(_))), "{error:?}");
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
