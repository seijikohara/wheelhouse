//! Tests with a real API server. The document `docs/development.md` explains how
//! to start one.

mod changing;
mod containers;
mod reading;
mod watching;

use std::{
    env, fs,
    io::{Read as _, Write as _},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use serde_json::Value;
use tempfile::TempDir;

use crate::{
    Change, Changed, Cluster, Context, Control, Error, KubeconfigSource, ObjectRef, ResourceType,
    ShellEnvironment, testing::eventually,
};

/// The kubeconfig of the disposable cluster.
const KUBECONFIG_VARIABLE: &str = "WHEELHOUSE_TEST_KUBECONFIG";
/// The folder with `kubectl`, `etcdctl`, and `helm`.
const TOOLS_VARIABLE: &str = "WHEELHOUSE_TEST_TOOLS";
/// The address of the database behind the API server.
const ETCD_VARIABLE: &str = "WHEELHOUSE_TEST_ETCD";
/// The only place where a disposable cluster can run.
const LOCAL_SERVER: &str = "https://127.0.0.1:";

/// Reviews a change, and performs it at once.
fn try_perform(cluster: &Cluster, change: &Change) -> Result<Vec<Changed>, Error> {
    let control = Control::default();
    cluster.perform(&cluster.preview(change, &control)?, &control)
}

/// The disposable cluster, and a namespace for one test.
struct TestCluster {
    context: Context,
    tools: PathBuf,
    folder: TempDir,
    namespace: String,
}

impl TestCluster {
    fn new(test: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let variable = |name: &str| {
            env::var(name).unwrap_or_else(|_| panic!("set {name}, see docs/development.md"))
        };
        let source = KubeconfigSource::file(variable(KUBECONFIG_VARIABLE));
        let context = source.contexts().unwrap().remove(0);
        // The tests must never reach a cluster of the user.
        assert!(
            context.server.starts_with(LOCAL_SERVER) && context.program.is_none(),
            "{} is not a disposable cluster",
            context.server
        );
        let count = COUNT.fetch_add(1, Ordering::SeqCst);
        let cluster = Self {
            context,
            tools: variable(TOOLS_VARIABLE).into(),
            folder: tempfile::tempdir().unwrap(),
            namespace: format!("{test}-{}-{count}", std::process::id()),
        };
        cluster.kubectl(&["create", "namespace", &cluster.namespace]);
        cluster
    }

    fn environment(&self) -> ShellEnvironment {
        crate::testing::environment(&self.tools)
    }

    fn connect(&self) -> Cluster {
        self.connect_through(&self.context)
    }

    fn connect_through(&self, context: &Context) -> Cluster {
        Cluster::connect(context, &self.environment(), false, &Control::default()).unwrap()
    }

    /// Runs `kubectl` in the namespace of the test. The result is independent of
    /// this crate.
    fn kubectl(&self, arguments: &[&str]) -> String {
        self.try_kubectl(arguments)
            .unwrap_or_else(|error| panic!("kubectl {arguments:?}: {error}"))
    }

    fn try_kubectl(&self, arguments: &[&str]) -> Result<String, String> {
        let output = Command::new(self.tools.join("kubectl"))
            .arg("--kubeconfig")
            .arg(&self.context.source.paths()[0])
            .args(["--namespace", &self.namespace])
            .args(arguments)
            .env("HOME", self.folder.path())
            .env_remove("KUBECONFIG")
            .output()
            .unwrap();
        if output.status.success() {
            Ok(String::from_utf8(output.stdout).unwrap())
        } else {
            Err(String::from_utf8(output.stderr).unwrap())
        }
    }

    /// Creates the objects of a manifest.
    fn apply(&self, manifest: &str) {
        let path = self.folder.path().join("manifest.yaml");
        fs::write(&path, manifest).unwrap();
        self.kubectl(&["apply", "--filename", path.to_str().unwrap()]);
    }

    /// Reads an object with `kubectl`.
    fn get(&self, name: &str) -> Value {
        serde_json::from_str(&self.kubectl(&["get", name, "--output", "json"])).unwrap()
    }

    fn reference(&self, resource: ResourceType, name: &str) -> ObjectRef {
        ObjectRef::new(resource, Some(&self.namespace), name)
    }

    /// Removes the history of all objects from the database.
    fn forget_history(&self) {
        let etcdctl = |arguments: &[&str]| {
            let output = Command::new(self.tools.join("etcdctl"))
                .args(["--endpoints", &env::var(ETCD_VARIABLE).unwrap()])
                .args(arguments)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let status = etcdctl(&["endpoint", "status", "--write-out", "json"]);
        let status: Value = serde_json::from_str(&status).unwrap();
        let revision = status[0]["Status"]["header"]["revision"].to_string();
        etcdctl(&["compact", &revision]);
    }

    /// Writes a kubeconfig that leads to a proxy.
    fn through(&self, proxy: &Proxy) -> Context {
        let path = &self.context.source.paths()[0];
        let server = format!("https://{}", proxy.address);
        let content = fs::read_to_string(path).unwrap();
        let path = self.folder.path().join("proxied");
        fs::write(&path, content.replace(&self.context.server, &server)).unwrap();
        KubeconfigSource::file(path).contexts().unwrap().remove(0)
    }
}

impl Drop for TestCluster {
    fn drop(&mut self) {
        let _ = self.try_kubectl(&["delete", "namespace", &self.namespace, "--wait=false"]);
    }
}

/// Forwards the connections to the API server, and fails on request.
struct Proxy {
    address: SocketAddr,
    connections: Arc<Mutex<Vec<Arc<ProxyConnection>>>>,
    /// Whether the proxy accepts no new connections.
    is_blocked: Arc<AtomicBool>,
}

struct ProxyConnection {
    client: TcpStream,
    server: TcpStream,
    /// Whether the data stays in the proxy, as after a sleep of the computer.
    is_frozen: AtomicBool,
    is_open: AtomicBool,
}

impl Proxy {
    fn new(server: &str) -> Self {
        let server: SocketAddr = server.strip_prefix("https://").unwrap().parse().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = Self {
            address: listener.local_addr().unwrap(),
            connections: Arc::default(),
            is_blocked: Arc::default(),
        };
        let connections = proxy.connections.clone();
        let is_blocked = proxy.is_blocked.clone();
        thread::spawn(move || {
            for client in listener.incoming() {
                let client = client.unwrap();
                if is_blocked.load(Ordering::SeqCst) {
                    continue;
                }
                let connection = Arc::new(ProxyConnection {
                    client,
                    server: TcpStream::connect(server).unwrap(),
                    is_frozen: AtomicBool::new(false),
                    is_open: AtomicBool::new(true),
                });
                connections.lock().unwrap().push(connection.clone());
                let other = connection.clone();
                thread::spawn(move || other.copy(&other.client, &other.server));
                thread::spawn(move || connection.copy(&connection.server, &connection.client));
            }
        });
        proxy
    }

    fn open(&self) -> Vec<Arc<ProxyConnection>> {
        let connections = self.connections.lock().unwrap();
        let is_open =
            |connection: &&Arc<ProxyConnection>| connection.is_open.load(Ordering::SeqCst);
        connections.iter().filter(is_open).cloned().collect()
    }

    /// Closes all connections.
    fn cut(&self) {
        for connection in self.open() {
            connection.close();
        }
    }

    /// Stops the data of all connections, but keeps them open.
    fn freeze(&self) {
        for connection in self.open() {
            connection.is_frozen.store(true, Ordering::SeqCst);
        }
    }

    fn block(&self, is_blocked: bool) {
        self.is_blocked.store(is_blocked, Ordering::SeqCst);
    }
}

impl ProxyConnection {
    fn copy(&self, mut from: &TcpStream, mut to: &TcpStream) {
        let mut buffer = [0; 1 << 16];
        while let Ok(count) = from.read(&mut buffer) {
            while self.is_frozen.load(Ordering::SeqCst) && self.is_open.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(10));
            }
            if count == 0 || to.write_all(&buffer[..count]).is_err() {
                break;
            }
        }
        self.close();
    }

    fn close(&self) {
        self.is_open.store(false, Ordering::SeqCst);
        let _ = self.client.shutdown(Shutdown::Both);
        let _ = self.server.shutdown(Shutdown::Both);
    }
}
