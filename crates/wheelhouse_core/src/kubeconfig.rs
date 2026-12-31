//! Reads the kubeconfig files. The crate never writes them.

use std::{
    env,
    ffi::OsString,
    io,
    path::{self, Path, PathBuf},
};

use kube::config::{self, KubeConfigOptions, Kubeconfig, KubeconfigError};

use crate::{Error, ShellEnvironment};

/// The kubeconfig file in the home folder.
const DEFAULT_FILE: &str = ".kube/config";
/// The namespace of a context that names none.
const DEFAULT_NAMESPACE: &str = "default";

/// Kubeconfig files that belong together. The first file that sets a value wins,
/// as in `kubectl`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KubeconfigSource {
    paths: Vec<PathBuf>,
    /// A missing file is normal at the places where `kubectl` looks.
    is_optional: bool,
}

impl KubeconfigSource {
    /// Returns the files that `kubectl` reads in a terminal: the files in
    /// `KUBECONFIG`, or else `~/.kube/config`.
    pub fn of_terminal(environment: &ShellEnvironment) -> Self {
        let named: Vec<PathBuf> = environment
            .kubeconfig
            .as_ref()
            .map(|value| env::split_paths(value).collect())
            .unwrap_or_default();
        let mut paths: Vec<PathBuf> = named
            .into_iter()
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            paths.extend(
                environment
                    .home
                    .as_ref()
                    .map(|home| home.join(DEFAULT_FILE)),
            );
        }
        Self {
            paths,
            is_optional: true,
        }
    }

    /// Returns a source for a file that the user added. Its names are
    /// independent of the names in other sources.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            paths: vec![path.into()],
            is_optional: false,
        }
    }

    /// Returns the files.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Reads the contexts in the order of the files.
    ///
    /// # Errors
    ///
    /// Returns an error if a file is not readable or not valid.
    pub fn contexts(&self) -> Result<Vec<Context>, Error> {
        let config = self.read()?;
        let current = config.current_context.as_deref();
        let contexts = config.contexts.iter().filter_map(|named| {
            let context = named.context.as_ref()?;
            let cluster = cluster(&config, context);
            let program = config
                .auth_infos
                .iter()
                .find(|user| Some(&user.name) == context.user.as_ref())
                .and_then(|named| named.auth_info.as_ref()?.exec.as_ref()?.command.clone());
            Some(Context {
                name: named.name.clone(),
                cluster: context.cluster.clone(),
                user: context.user.clone(),
                namespace: context
                    .namespace
                    .clone()
                    .filter(|namespace| !namespace.is_empty())
                    .unwrap_or_else(|| DEFAULT_NAMESPACE.to_owned()),
                server: cluster
                    .and_then(|cluster| cluster.server.clone())
                    .unwrap_or_default(),
                skips_verification: cluster
                    .and_then(|cluster| cluster.insecure_skip_tls_verify)
                    .unwrap_or_default(),
                program,
                is_current: current == Some(named.name.as_str()),
                source: self.clone(),
            })
        });
        Ok(contexts.collect())
    }

    /// Returns the value of `KUBECONFIG` that selects the files in every working folder.
    pub(crate) fn variable(&self) -> Result<OsString, Error> {
        let paths = self.paths.iter().map(path::absolute);
        let paths = paths.collect::<io::Result<Vec<_>>>()?;
        env::join_paths(paths).map_err(|error| Error::NotPossible(error.to_string()))
    }

    fn read(&self) -> Result<Kubeconfig, Error> {
        self.paths
            .iter()
            .filter(|path| !self.is_optional || path.exists())
            .try_fold(Kubeconfig::default(), |config, path| {
                let next = Kubeconfig::read_from(path).map_err(|error| unreadable(path, &error))?;
                config.merge(next).map_err(|error| unreadable(path, &error))
            })
    }
}

/// A cluster together with a user, as a kubeconfig file describes it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Context {
    /// The name.
    pub name: String,
    /// The name of the cluster.
    pub cluster: String,
    /// The name of the user.
    pub user: Option<String>,
    /// The namespace to show first.
    pub namespace: String,
    /// The address of the API server. The text is empty if the kubeconfig does
    /// not describe the cluster.
    pub server: String,
    /// Whether the connection accepts every certificate. Another server can then
    /// pretend to be the API server, and receive the credentials.
    pub skips_verification: bool,
    /// The program that signs the user in, such as `aws`.
    pub program: Option<String>,
    /// Whether `kubectl` uses the context by default.
    pub is_current: bool,
    /// The files that contain the context.
    pub source: KubeconfigSource,
}

impl Context {
    /// Identifies the context in the settings of the app. The value stays the
    /// same after the kubeconfig file moves, so a protection stays in place.
    pub fn id(&self) -> String {
        format!("{}@{}", self.name, self.server)
    }

    /// Fails if the context leads to another server than at the time of the selection.
    pub(crate) fn check_server(&self) -> Result<(), Error> {
        self.compare_server(&self.source.read()?)
    }

    fn compare_server(&self, config: &Kubeconfig) -> Result<(), Error> {
        let named = config.contexts.iter().find(|named| named.name == self.name);
        let context = named.and_then(|named| named.context.as_ref());
        let cluster = context.and_then(|context| cluster(config, context));
        match cluster.and_then(|cluster| cluster.server.clone()) {
            Some(server) if server != self.server => Err(Error::ServerChanged {
                context: self.name.clone(),
                server,
            }),
            // The next step explains a missing context or cluster.
            _ => Ok(()),
        }
    }

    /// Reads the connection settings, including the credentials. The settings lead to
    /// the server that the user selected.
    pub(crate) async fn read_config(&self) -> Result<kube::Config, Error> {
        let options = KubeConfigOptions {
            context: Some(self.name.clone()),
            ..KubeConfigOptions::default()
        };
        let config = self.source.read()?;
        self.compare_server(&config)?;
        let mut config = kube::Config::from_custom_kubeconfig(config, &options)
            .await
            .map_err(|error| Error::Context {
                context: self.name.clone(),
                message: explain(&error),
            })?;
        config.default_namespace.clone_from(&self.namespace);
        Ok(config)
    }
}

/// Returns the cluster of a context.
fn cluster<'a>(config: &'a Kubeconfig, context: &config::Context) -> Option<&'a config::Cluster> {
    let mut clusters = config.clusters.iter();
    let named = clusters.find(|cluster| cluster.name == context.cluster)?;
    named.cluster.as_ref()
}

fn unreadable(path: &Path, error: &KubeconfigError) -> Error {
    Error::Kubeconfig {
        path: path.to_owned(),
        message: explain(error),
    }
}

/// Explains an error without the content of the file, because the file can
/// contain tokens and passwords.
fn explain(error: &KubeconfigError) -> String {
    match error {
        KubeconfigError::ReadConfig(error, _) => error.to_string(),
        KubeconfigError::Parse(error) => match error.location() {
            Some(location) => format!(
                "line {}, column {} is not a valid kubeconfig",
                location.line(),
                location.column()
            ),
            None => "the text is not a valid kubeconfig".to_owned(),
        },
        KubeconfigError::KindMismatch | KubeconfigError::ApiVersionMismatch => {
            "the file has another version than the files before it".to_owned()
        }
        KubeconfigError::LoadContext(name) => format!("no file contains the context {name:?}"),
        KubeconfigError::LoadClusterOfContext(name) => {
            format!("no file contains the cluster {name:?}")
        }
        KubeconfigError::MissingClusterUrl => "the cluster has no server address".to_owned(),
        KubeconfigError::ParseClusterUrl(_) => "the server address is not a URL".to_owned(),
        KubeconfigError::ParseProxyUrl(_) => "the proxy address is not a URL".to_owned(),
        KubeconfigError::LoadCertificateAuthority(_) | KubeconfigError::ParseCertificates(_) => {
            "the certificate authority is not readable".to_owned()
        }
        KubeconfigError::LoadClientCertificate(_) => {
            "the client certificate is not readable".to_owned()
        }
        KubeconfigError::LoadClientKey(_) => "the client key is not readable".to_owned(),
        _ => "the connection settings are not valid".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const FIRST: &str = "
apiVersion: v1
kind: Config
current-context: staging
contexts:
- {name: staging, context: {cluster: blue, user: alice, namespace: shop}}
- {name: broken, context: {cluster: missing, user: alice}}
clusters:
- {name: blue, cluster: {server: 'https://blue.example.com'}}
users:
- {name: alice, user: {token: hunter2}}
";
    const SECOND: &str = "
apiVersion: v1
kind: Config
current-context: production
contexts:
- {name: production, context: {cluster: green, user: bob}}
- {name: staging, context: {cluster: green, user: bob}}
clusters:
- {name: green, cluster: {server: 'https://green.example.com'}}
users:
- name: bob
  user:
    exec: {apiVersion: client.authentication.k8s.io/v1, command: aws, args: [eks, get-token]}
";

    fn environment(kubeconfig: Option<OsString>, home: &Path) -> ShellEnvironment {
        ShellEnvironment {
            search_path: "/usr/bin".into(),
            kubeconfig,
            home: Some(home.to_owned()),
        }
    }

    fn names(contexts: &[Context]) -> Vec<&str> {
        contexts.iter().map(|context| &*context.name).collect()
    }

    #[test]
    fn merges_the_files_of_the_environment() {
        let folder = tempfile::tempdir().unwrap();
        let (first, second) = (folder.path().join("first"), folder.path().join("second"));
        fs::write(&first, FIRST).unwrap();
        fs::write(&second, SECOND).unwrap();
        // The variable can contain empty parts and files that do not exist yet.
        let value = env::join_paths([&first, Path::new(""), &folder.path().join("no"), &second]);
        let source = KubeconfigSource::of_terminal(&environment(value.ok(), folder.path()));
        let contexts = source.contexts().unwrap();
        assert_eq!(names(&contexts), ["staging", "broken", "production"]);
        // The first file wins.
        assert_eq!(contexts[0].server, "https://blue.example.com");
        assert_eq!(contexts[0].namespace, "shop");
        assert!(contexts[0].is_current && !contexts[2].is_current);
        assert_eq!(contexts[0].program, None);
        assert_eq!(contexts[1].server, "");
        assert_eq!(contexts[2].namespace, "default");
        assert_eq!(contexts[2].program.as_deref(), Some("aws"));
    }

    #[test]
    fn reads_the_file_in_the_home_folder_by_default() {
        let home = tempfile::tempdir().unwrap();
        for kubeconfig in [None, Some(OsString::new())] {
            let source = KubeconfigSource::of_terminal(&environment(kubeconfig, home.path()));
            assert_eq!(source.paths(), [home.path().join(".kube/config")]);
            assert_eq!(source.contexts().unwrap(), []);
        }
        fs::create_dir(home.path().join(".kube")).unwrap();
        fs::write(home.path().join(".kube/config"), SECOND).unwrap();
        let source = KubeconfigSource::of_terminal(&environment(None, home.path()));
        assert_eq!(
            names(&source.contexts().unwrap()),
            ["production", "staging"]
        );
    }

    #[test]
    fn a_missing_file_of_the_user_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("missing");
        assert!(matches!(
            KubeconfigSource::file(&path).contexts(),
            Err(Error::Kubeconfig { path: reported, .. }) if reported == path
        ));
    }

    #[test]
    fn an_error_does_not_show_the_content_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config");
        for content in [
            "users:\n- name: a\n  user: {token: hunter2",
            "users: hunter2",
            "users:\n- hunter2",
            "users:\n- name: a\n  user: hunter2",
            "users:\n- name: a\n  user: {exec: hunter2}",
        ] {
            fs::write(&path, content).unwrap();
            let error = KubeconfigSource::file(&path).contexts().unwrap_err();
            let text = format!("{error} {error:?}");
            assert!(!text.contains("hunter2"), "{text}");
            assert!(text.contains("line"), "{text}");
        }
    }

    #[test]
    fn a_context_tells_that_it_skips_the_verification() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config");
        let server = "server: 'https://blue.example.com'";
        for (setting, expected) in [
            ("", false),
            (", insecure-skip-tls-verify: false", false),
            (", insecure-skip-tls-verify: true", true),
        ] {
            fs::write(&path, FIRST.replace(server, &format!("{server}{setting}"))).unwrap();
            let contexts = KubeconfigSource::file(&path).contexts().unwrap();
            assert_eq!(contexts[0].skips_verification, expected, "{setting}");
            // The value describes the real connection.
            let config = futures_executor::block_on(contexts[0].read_config()).unwrap();
            assert_eq!(config.accept_invalid_certs, expected, "{setting}");
            // No cluster belongs to the context.
            assert!(!contexts[1].skips_verification);
        }
    }

    #[test]
    fn a_context_with_a_new_server_needs_a_new_selection() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config");
        fs::write(&path, FIRST).unwrap();
        let context = KubeconfigSource::file(&path).contexts().unwrap().remove(0);
        let read = || futures_executor::block_on(context.read_config());
        assert_eq!(read().unwrap().cluster_url, "https://blue.example.com/");
        // Other changes, such as a new token, have no effect on the selection.
        fs::write(&path, FIRST.replace("hunter2", "hunter3")).unwrap();
        assert!(read().is_ok());
        assert_eq!(context.check_server(), Ok(()));

        fs::write(
            &path,
            FIRST.replace("blue.example.com", "other.example.com"),
        )
        .unwrap();
        let changed = Error::ServerChanged {
            context: "staging".to_owned(),
            server: "https://other.example.com".to_owned(),
        };
        assert_eq!(read().unwrap_err(), changed);
        assert_eq!(context.check_server(), Err(changed));

        // A missing cluster has its own explanation.
        fs::write(&path, FIRST.replace("name: blue", "name: red")).unwrap();
        assert!(matches!(read(), Err(Error::Context { .. })));
    }

    #[test]
    fn a_context_keeps_its_identity_after_its_file_moves() {
        let folder = tempfile::tempdir().unwrap();
        let ids = ["a", "b"].map(|name| {
            let path = folder.path().join(name);
            fs::write(&path, FIRST).unwrap();
            KubeconfigSource::file(path).contexts().unwrap()[0].id()
        });
        assert_eq!(ids[0], ids[1]);
        assert_eq!(ids[0], "staging@https://blue.example.com");
    }
}
