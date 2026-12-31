//! Changes the values and the chart of a release.

use std::{fmt, path::PathBuf, str::FromStr};

use jiff::Timestamp;
use serde_json::Value;

use super::{
    Call, Program, REVIEW_LIFE, Release, ReleaseContent, change_token, content, folder, history,
    read_content, read_release,
};
use crate::{Context, Error, ShellEnvironment, connection::Connection, oidc::Life};

const REGISTRY: &str = "oci://";
const REPOSITORIES: [&str; 2] = ["https://", "http://"];

/// The place of a chart. No release contains the place of its chart.
///
/// The text form is the one that the user entered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChartLocation {
    /// The address of a repository, such as `https://charts.example.com`. The chart has
    /// the name that the release contains.
    Repository(String),
    /// The address of a chart in a registry, such as `oci://example.com/charts/web`.
    Registry(String),
    /// The full path of a folder with a chart. The folder contains one version.
    Folder(PathBuf),
}

impl FromStr for ChartLocation {
    type Err = Error;

    /// Refuses an address with credentials, because the app stores and shows the address.
    fn from_str(text: &str) -> Result<Self, Error> {
        let text = text.trim();
        if text.starts_with('/') {
            return Ok(Self::Folder(text.into()));
        }
        let mut schemes = REPOSITORIES.into_iter().chain([REGISTRY]);
        let Some(rest) = schemes.find_map(|scheme| text.strip_prefix(scheme)) else {
            return Err(Error::NotPossible(
                "The location of a chart starts with https://, http://, oci://, or the / of a \
                 full path"
                    .to_owned(),
            ));
        };
        let host = rest.split('/').next().unwrap_or_default();
        if host.is_empty() || rest.contains(char::is_whitespace) {
            return Err(Error::NotPossible(
                "The location of the chart is not a valid address".to_owned(),
            ));
        }
        if host.contains('@') || rest.contains(['?', '#']) {
            return Err(Error::NotPossible(
                "The location of a chart cannot contain a user name, a password, or a token. \
                 Remove the credentials from the address"
                    .to_owned(),
            ));
        }
        Ok(if text.starts_with(REGISTRY) {
            Self::Registry(text.to_owned())
        } else {
            Self::Repository(text.to_owned())
        })
    }
}

impl fmt::Display for ChartLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(address) | Self::Registry(address) => formatter.write_str(address),
            Self::Folder(folder) => folder.display().fmt(formatter),
        }
    }
}

/// A new version of a release. The debug output does not contain the values, because
/// they can contain secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct ReleaseUpgrade {
    /// The release.
    pub release: Release,
    /// The place of the chart.
    pub location: ChartLocation,
    /// The version of the chart. `None` means the newest one. A folder ignores it.
    pub version: Option<String>,
    /// All values of the user as YAML. The defaults of the chart apply to the others.
    pub values: String,
}

impl fmt::Debug for ReleaseUpgrade {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReleaseUpgrade")
            .field("release", &self.release)
            .field("location", &self.location)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// An upgrade with its effect on the release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewedUpgrade {
    /// The upgrade.
    pub upgrade: ReleaseUpgrade,
    /// The newest revision at the time of the review.
    pub before: ReleaseContent,
    /// The next revision.
    pub after: ReleaseContent,
    /// The objects that Helm creates only during the upgrade, such as `Job/migrate`. The
    /// manifest does not contain them.
    pub hooks: Vec<String>,
    /// Identifies the files of a chart in a folder. `None` means a repository or a registry,
    /// where the version identifies the chart.
    pub folder_digest: Option<[u8; 32]>,
}

/// Returns the hooks that run during an upgrade.
fn upgrade_hooks(answer: &Value) -> Vec<String> {
    let runs = |hook: &&Value| {
        let mut events = hook["events"].as_array().into_iter().flatten();
        events.any(|event| event == "pre-upgrade" || event == "post-upgrade")
    };
    let name = |hook: &Value| {
        let text = |field: &str| hook[field].as_str().unwrap_or_default().to_owned();
        format!("{}/{}", text("kind"), text("name"))
    };
    let hooks = answer["hooks"].as_array().into_iter().flatten();
    hooks.filter(runs).map(name).collect()
}

/// Returns whether a text is the name of a chart, and not a path or an address.
/// Everybody who can write the objects of a release can write a wrong name.
fn is_chart_name(name: &str) -> bool {
    let is_valid = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    name.bytes().all(is_valid) && name.contains(|letter: char| letter.is_ascii_alphanumeric())
}

/// Returns the call without the options that differ between the review and the upgrade.
fn call<'a>(
    upgrade: &'a ReleaseUpgrade,
    version: Option<&str>,
    first: &[&str],
) -> Result<Call<'a>, Error> {
    let mut options: Vec<String> = first.iter().map(|&option| option.to_owned()).collect();
    let chart = &upgrade.release.chart;
    let operand = match &upgrade.location {
        ChartLocation::Repository(_) if !is_chart_name(chart) => {
            return Err(Error::NotPossible(format!(
                "The release contains {chart:?}, which is not the name of a chart. Find out who \
                 created the release"
            )));
        }
        ChartLocation::Repository(address) => {
            options.push(format!("--repo={address}"));
            chart.clone()
        }
        location => location.to_string(),
    };
    if let Some(version) = version
        && !matches!(upgrade.location, ChartLocation::Folder(_))
    {
        options.push(format!("--version={version}"));
    }
    // The text contains all values, and the standard input leaves no trace on the disk.
    options.extend(["--reset-values", "--values=-"].map(str::to_owned));
    Ok(Call {
        verb: "upgrade",
        release: &upgrade.release,
        options,
        operands: vec![operand],
        input: Some(&upgrade.values),
    })
}

/// Returns the digest of a chart in a folder. Returns `None` for another location.
async fn folder_digest(location: &ChartLocation) -> Result<Option<[u8; 32]>, Error> {
    match location {
        ChartLocation::Folder(path) => folder::digest(path).await.map(Some),
        ChartLocation::Repository(_) | ChartLocation::Registry(_) => Ok(None),
    }
}

/// Returns the newest revision. Helm reads all revisions, so none can have a problem.
async fn newest(connection: &Connection, release: &Release) -> Result<Release, Error> {
    let history = history(connection, release).await?;
    if let Some(problem) = history.iter().find_map(|release| release.problem.clone()) {
        return Err(Error::NotPossible(problem));
    }
    history
        .into_iter()
        .next()
        .ok_or_else(|| Error::NotFound(format!("The release {:?} does not exist", release.name)))
}

/// Returns the effect of an upgrade. The caller must check the protection of the context.
pub(crate) async fn preview(
    connection: &Connection,
    environment: &ShellEnvironment,
    context: &Context,
    upgrade: &ReleaseUpgrade,
) -> Result<ReviewedUpgrade, Error> {
    let newest = newest(connection, &upgrade.release).await?;
    let before = content(connection, &newest).await?;
    let version = upgrade.version.as_deref();
    let call = call(upgrade, version, &["--dry-run=server", "--output=json"])?;
    let token = connection.program_token(Life::AtLeast(REVIEW_LIFE)).await?;
    let program = call.prepare(context, token)?;
    // A change during the review then differs from the digest.
    let folder_digest = folder_digest(&upgrade.location).await?;
    let output = program.run(environment).await?;
    let unknown = || {
        Error::NotPossible(
            "The program helm returned an unknown answer. Update it with `brew upgrade helm`"
                .to_owned(),
        )
    };
    // The error of the parser could quote the release.
    let answer: Value = serde_json::from_slice(&output).map_err(|_| unknown())?;
    // The next revision has no object before the upgrade.
    let after = read_release(&answer, newest.store, "");
    if (&after.name, &after.namespace) != (&newest.name, &newest.namespace) {
        return Err(unknown());
    }
    if after.revision != newest.revision + 1 {
        return Err(changed(&newest));
    }
    Ok(ReviewedUpgrade {
        upgrade: upgrade.clone(),
        before,
        after: read_content(&answer, after),
        hooks: upgrade_hooks(&answer),
        folder_digest,
    })
}

/// Prepares an upgrade. The caller must check the protection of the context. See
/// [`change_token`] for `accepted_end`.
pub(crate) async fn prepare_upgrade<'a>(
    connection: &Connection,
    context: &Context,
    reviewed: &'a ReviewedUpgrade,
    accepted_end: Option<Timestamp>,
) -> Result<Program<'a>, Error> {
    let before = &reviewed.before.release;
    let present = newest(connection, before).await?;
    if (present.revision, &present.uid) != (before.revision, &before.uid) {
        return Err(changed(before));
    }
    // A repository can have a newer version now.
    let version = Some(&*reviewed.after.release.chart_version);
    let call = call(&reviewed.upgrade, version, &[])?;
    let token = change_token(connection, accepted_end).await?;
    let program = call.prepare(context, token)?;
    // The comparison is the last step, because the preparation can wait for a new token.
    let location = &reviewed.upgrade.location;
    if folder_digest(location).await? != reviewed.folder_digest {
        return Err(Error::Outdated(format!(
            "The files in {location} changed after your review"
        )));
    }
    Ok(program)
}

fn changed(release: &Release) -> Error {
    Error::Outdated(format!(
        "The release {:?} has another revision than at your review",
        release.name
    ))
}

#[cfg(test)]
mod tests {
    use std::{fs, thread, time::Instant};

    use serde_json::json;

    use super::{
        super::tests::{release, server, write_program},
        *,
    };
    use crate::{
        Cluster, Control, HELM_STOP_TIME, Namespaces,
        testing::{FakeServer, eventually},
    };

    fn location(text: &str) -> ChartLocation {
        text.parse().unwrap()
    }

    /// Returns the upgrade of the release on the server.
    fn upgrade(cluster: &Cluster, text: &str, version: Option<&str>) -> ReleaseUpgrade {
        let releases = cluster.releases(&Namespaces::All, &Control::default());
        ReleaseUpgrade {
            release: releases.unwrap().releases.remove(0),
            location: location(text),
            version: version.map(str::to_owned),
            values: "token: hunter2\n".to_owned(),
        }
    }

    /// Creates a program that records its arguments and its input, and answers with the
    /// next revision.
    fn write_helm(server: &FakeServer, revision: u32) {
        let folder = server.folder.path().display();
        let mut answer = release("demo", "shop", revision);
        answer["chart"]["metadata"]["version"] = "1.3.0".into();
        answer["config"] = json!({"token": "hunter2"});
        answer["manifest"] = "kind: ConfigMap\n".into();
        answer["hooks"] = json!([
            {"kind": "Job", "name": "migrate", "events": ["pre-install", "pre-upgrade"]},
            {"kind": "Pod", "name": "check", "events": ["test"]},
        ]);
        fs::write(server.folder.path().join("answer"), answer.to_string()).unwrap();
        let script = format!(
            "echo \"$@\" >> '{folder}/calls'\ncat > '{folder}/input'\ncat '{folder}/answer'"
        );
        write_program(server, &script);
    }

    /// Creates a chart in the folder of the server, and returns its path.
    fn write_chart(server: &FakeServer, name: &str) -> String {
        let folder = server.folder.path().join(name);
        fs::create_dir_all(folder.join("templates")).unwrap();
        fs::write(folder.join("Chart.yaml"), "name: web\n").unwrap();
        fs::write(folder.join("templates/web.yaml"), "kind: Service\n").unwrap();
        folder.to_str().unwrap().to_owned()
    }

    fn read(server: &FakeServer, name: &str) -> String {
        fs::read_to_string(server.folder.path().join(name)).unwrap_or_default()
    }

    #[test]
    fn a_location_has_three_forms_and_no_credentials() {
        assert_eq!(
            location(" https://charts.example.com/stable "),
            ChartLocation::Repository("https://charts.example.com/stable".to_owned())
        );
        assert_eq!(
            location("http://localhost:8080"),
            ChartLocation::Repository("http://localhost:8080".to_owned())
        );
        let registry = location("oci://example.com/charts/web");
        assert!(matches!(registry, ChartLocation::Registry(_)));
        assert_eq!(registry.to_string(), "oci://example.com/charts/web");
        let folder = location("/Users/me/my charts/web");
        assert_eq!(
            folder,
            ChartLocation::Folder("/Users/me/my charts/web".into())
        );
        for text in [
            "",
            "web",
            "charts/web",
            "--post-renderer=/tmp/a",
            "file:///tmp/a",
        ] {
            let error = text.parse::<ChartLocation>().unwrap_err().to_string();
            for form in REPOSITORIES.into_iter().chain([REGISTRY, "full path"]) {
                assert!(error.contains(form), "{form} is not in: {error}");
            }
        }
        for text in ["https://", "oci:///web", "https://example.com/a b"] {
            assert!(text.parse::<ChartLocation>().is_err(), "{text}");
        }
        for text in [
            "https://me:hunter2@example.com",
            "oci://hunter2@example.com/web",
            "https://example.com/?token=hunter2",
            "https://example.com/#hunter2",
        ] {
            let error = text.parse::<ChartLocation>().unwrap_err().to_string();
            assert!(error.contains("Remove the credentials"), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn an_upgrade_uses_the_reviewed_version() {
        let start = "--namespace=shop --kube-context=test";
        let end = "--reset-values --values=- -- demo";
        for (place, options, chart) in [
            (
                "https://charts.example.com",
                "--repo=https://charts.example.com ",
                "web",
            ),
            ("oci://example.com/web", "", "oci://example.com/web"),
        ] {
            let (server, control) = (server(&[]), Control::default());
            write_helm(&server, 3);
            let cluster = server.connect();
            // The newest version can change until the user confirms.
            let upgrade = upgrade(&cluster, place, None);
            let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
            assert_eq!(reviewed.before.release, upgrade.release);
            assert_eq!(reviewed.after.release.revision, 3);
            assert_eq!(reviewed.after.release.chart_version, "1.3.0");
            assert_eq!(reviewed.after.values, "token: hunter2\n");
            assert_eq!(reviewed.after.manifest, "kind: ConfigMap\n");
            assert_eq!(reviewed.hooks, ["Job/migrate"]);
            assert_eq!(read(&server, "input"), "token: hunter2\n");
            let review =
                format!("upgrade {start} --dry-run=server --output=json {options}{end} {chart}\n");
            assert_eq!(read(&server, "calls"), review);
            cluster.upgrade_release(&reviewed, None, &control).unwrap();
            let change = format!("upgrade {start} {options}--version=1.3.0 {end} {chart}\n");
            assert_eq!(read(&server, "calls"), review + &change);
            assert_eq!(read(&server, "input"), "token: hunter2\n");
            // The values do not reach a log.
            assert!(!format!("{reviewed:?}").contains("hunter2"));
        }
    }

    #[test]
    fn a_folder_decides_the_version() {
        let (server, control) = (server(&[]), Control::default());
        write_helm(&server, 3);
        let cluster = server.connect();
        let folder = write_chart(&server, "my web");
        let upgrade = upgrade(&cluster, &folder, Some("9.9.9"));
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        cluster.upgrade_release(&reviewed, None, &control).unwrap();
        let calls = read(&server, "calls");
        assert!(!calls.contains("--version"), "{calls}");
        assert!(calls.ends_with(&format!("-- demo {folder}\n")), "{calls}");
    }

    #[test]
    fn an_upgrade_stops_if_the_folder_changed() {
        let (server, control) = (server(&[]), Control::default());
        write_helm(&server, 3);
        let cluster = server.connect();
        let folder = write_chart(&server, "web");
        let upgrade = upgrade(&cluster, &folder, None);
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        let calls = read(&server, "calls");
        let template = std::path::Path::new(&folder).join("templates/web.yaml");
        // The version of the chart and the length of the file stay the same.
        fs::write(&template, "kind: Ingress\n").unwrap();
        let error = cluster
            .upgrade_release(&reviewed, None, &control)
            .unwrap_err();
        assert!(matches!(error, Error::Outdated(_)), "{error:?}");
        assert!(error.to_string().contains(&folder), "{error}");
        assert_eq!(read(&server, "calls"), calls, "helm did not run");

        // Another review shows the new content.
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        cluster.upgrade_release(&reviewed, None, &control).unwrap();
    }

    #[test]
    fn an_upgrade_stops_if_the_release_changed() {
        let (server, control) = (server(&[]), Control::default());
        // Another person created the revision 3 during the review.
        write_helm(&server, 4);
        let cluster = server.connect();
        let upgrade = upgrade(&cluster, &write_chart(&server, "web"), None);
        let error = cluster.preview_upgrade(&upgrade, &control);
        assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
        write_helm(&server, 3);
        let reviewed = cluster.preview_upgrade(&upgrade, &control).unwrap();
        let calls = read(&server, "calls");
        for (revision, uid) in [(1, "1"), (2, "0")] {
            let mut old = reviewed.clone();
            old.before.release.revision = revision;
            old.before.release.uid = uid.to_owned();
            let error = cluster.upgrade_release(&old, None, &control);
            assert!(matches!(error, Err(Error::Outdated(_))), "{error:?}");
        }
        cluster.set_protected(true);
        let error = cluster.upgrade_release(&reviewed, None, &control);
        assert!(matches!(error, Err(Error::Protected(_))), "{error:?}");
        assert!(cluster.preview_upgrade(&upgrade, &control).is_err());
        assert_eq!(read(&server, "calls"), calls);
    }

    #[test]
    fn a_failure_shows_the_message_of_helm_without_the_values() {
        let (server, control) = (server(&[]), Control::default());
        let cluster = server.connect();
        let mut upgrade = upgrade(&cluster, "https://charts.example.com", Some("2.0.0"));
        // The program ends before it reads its input.
        upgrade.values = "a: b\n".repeat(100_000);
        write_program(&server, "echo 'Error: no chart' >&2\nexit 1");
        let error = cluster.preview_upgrade(&upgrade, &control).unwrap_err();
        let Error::Command { command, message } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(message.as_str(), "Error: no chart");
        assert!(command.contains(" --version=2.0.0 ") && !command.contains("a: b"));
        write_program(&server, "echo hunter2");
        let error = cluster.preview_upgrade(&upgrade, &control).unwrap_err();
        assert!(!error.to_string().contains("hunter2"), "{error}");
        // A forged release cannot select a local folder.
        for chart in ["../web", "/tmp/web", "oci://example.com/web", "..", ""] {
            upgrade.release.chart = chart.to_owned();
            let error = cluster.preview_upgrade(&upgrade, &control);
            assert!(matches!(error, Err(Error::NotPossible(_))), "{error:?}");
        }
    }

    /// Helm stores the state `failed` after the signal. It first writes to its output, so
    /// it ends without the state if nobody reads the output any more. Only an upgrade
    /// handles the signal. A rollback and a removal end at once.
    #[test]
    fn a_stopped_upgrade_has_time_to_store_its_state() {
        let server = server(&[]);
        write_helm(&server, 3);
        let cluster = server.connect();
        let upgrade = upgrade(&cluster, "https://charts.example.com", None);
        let reviewed = cluster
            .preview_upgrade(&upgrade, &Control::default())
            .unwrap();
        let folder = server.folder.path().display();
        let script = format!(
            "if [ \"$1\" = upgrade ]; then\n\
             trap 'echo canceled; echo canceled >&2; sleep 1; \
             echo \"$1\" >> \"{folder}/failed\"; exit 1' TERM\n\
             fi\n\
             echo \"$1\" >> '{folder}/started'\n\
             while :; do sleep 0.1; done"
        );
        write_program(&server, &script);
        let release = &upgrade.release;
        type Change<'a> = &'a (dyn Fn(&Control) -> Result<(), Error> + Sync);
        let changes: [Change; 3] = [
            &|control| cluster.upgrade_release(&reviewed, None, control),
            &|control| cluster.roll_back_release(release, None, control),
            &|control| cluster.uninstall_release(release, None, control),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let control = Control::default();
            let (result, time) = thread::scope(|scope| {
                let result = scope.spawn(|| change(&control));
                eventually("the start of helm", || {
                    (read(&server, "started").lines().count() > index).then_some(())
                });
                let start = Instant::now();
                control.cancel();
                (result.join().unwrap(), start.elapsed())
            });
            // The release can contain a part of the change.
            assert_eq!(result, Err(Error::Unconfirmed(Box::new(Error::Canceled))));
            assert!(time < HELM_STOP_TIME, "{time:?}");
        }
        assert_eq!(read(&server, "started"), "upgrade\nrollback\nuninstall\n");
        assert_eq!(read(&server, "failed"), "upgrade\n");
    }
}
