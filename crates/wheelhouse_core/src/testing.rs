//! Servers for the tests of this crate.

use std::{
    collections::HashMap,
    fmt, fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, Once},
    thread,
    time::{Duration, Instant},
};

use futures_util::{Stream, StreamExt as _};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::time::{error::Elapsed, timeout};

use crate::{
    Cluster, Collection, Context, Control, Keyed, KubeconfigSource, ShellEnvironment, Update,
    Updates,
};

/// The time that a test waits for a change.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// Returns an environment without the settings of the user.
pub fn environment(folder: &Path) -> ShellEnvironment {
    ShellEnvironment {
        search_path: format!("{}:/usr/bin:/bin", folder.display()).into(),
        kubeconfig: None,
        home: Some(folder.to_owned()),
    }
}

/// Writes a kubeconfig with one context, and returns the context.
pub fn write_context(folder: &Path, server: &str, user: &Value) -> Context {
    let path = folder.join("kubeconfig.json");
    let config = json!({
        "apiVersion": "v1",
        "kind": "Config",
        "current-context": "test",
        "contexts": [{"name": "test", "context": {"cluster": "test", "user": "test"}}],
        "clusters": [{"name": "test", "cluster": {"server": server}}],
        "users": [{"name": "test", "user": user}],
    });
    fs::write(&path, config.to_string()).unwrap();
    KubeconfigSource::file(path).contexts().unwrap().remove(0)
}

/// Waits until `check` returns a value.
pub fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "still waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Collects the log messages of all crates.
struct Messages(Mutex<String>);

impl log::Log for Messages {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        *self.0.lock().unwrap() += &format!("{}: {}\n", record.target(), record.args());
    }

    fn flush(&self) {}
}

/// Returns all log messages of this process since the first call.
pub fn log_messages() -> String {
    static MESSAGES: Messages = Messages(Mutex::new(String::new()));
    static START: Once = Once::new();
    START.call_once(|| {
        log::set_logger(&MESSAGES).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
    MESSAGES.0.lock().unwrap().clone()
}

/// Returns the next value of a stream.
pub fn next<T>(stream: &mut (impl Stream<Item = T> + Unpin)) -> Option<T> {
    wait_for_next(stream).expect("the stream has no next value")
}

fn wait_for_next<T>(stream: &mut (impl Stream<Item = T> + Unpin)) -> Result<Option<T>, Elapsed> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async { timeout(PATIENCE, stream.next()).await })
}

/// Reads updates until the collection has the expected content.
pub fn read_until<T: Keyed + fmt::Debug>(
    updates: &mut Updates<Update<T>>,
    collection: &mut Collection<T>,
    what: &str,
    mut check: impl FnMut(&Collection<T>) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    while !check(collection) {
        let update = wait_for_next(updates)
            .ok()
            .filter(|_| Instant::now() < deadline);
        let Some(update) = update else {
            panic!("still waiting for {what}: {collection:?}");
        };
        collection.apply(update.expect("a watch does not end"));
    }
}

/// A request that a test server received.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn is_watch(&self) -> bool {
        self.query.contains("watch=true")
    }

    fn read(source: &mut BufReader<TcpStream>) -> Option<Self> {
        let mut line = String::new();
        source.read_line(&mut line).ok()?;
        let mut parts = line.split_whitespace();
        let method = parts.next()?.to_owned();
        let target = parts.next()?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let (path, query) = (path.to_owned(), query.to_owned());
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            source.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim().split_once(": ") else {
                break;
            };
            headers.insert(name.to_lowercase(), value.to_owned());
        }
        let length = headers
            .get("content-length")
            .map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        source.read_exact(&mut body).ok()?;
        Some(Self {
            method,
            path,
            query,
            headers,
            body,
        })
    }
}

/// The connection that carries one answer.
pub struct Answer(TcpStream);

impl Answer {
    /// Sends a complete answer.
    pub fn json(mut self, code: u16, body: &Value) {
        let body = body.to_string();
        let _ = write!(
            self.0,
            "HTTP/1.1 {code} Answer\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    /// Starts an answer that continues.
    pub fn start(&mut self) {
        let _ = self.0.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
    }

    /// Sends a part of an answer that continues. Returns whether the app still
    /// reads.
    pub fn send(&mut self, part: &str) -> bool {
        write!(self.0, "{:x}\r\n{part}\r\n", part.len()).is_ok()
    }

    /// Ends an answer that continues.
    pub fn finish(mut self) {
        let _ = self.0.write_all(b"0\r\n\r\n");
    }

    /// Waits until the app closes the connection.
    pub fn wait_for_close(mut self) {
        let _ = self.0.read(&mut [0]);
    }
}

/// A server with the answers of a test. It proves the behavior in situations that
/// a real API server does not repeat.
pub struct FakeServer {
    pub folder: TempDir,
    pub address: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl FakeServer {
    pub fn start(answer: impl Fn(&Request, Answer) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(answer);
        thread::spawn({
            let requests = requests.clone();
            move || {
                for stream in listener.incoming() {
                    let (requests, answer) = (requests.clone(), answer.clone());
                    thread::spawn(move || {
                        let stream = stream.unwrap();
                        let mut source = BufReader::new(stream.try_clone().unwrap());
                        let Some(request) = Request::read(&mut source) else {
                            return;
                        };
                        if request.path == "/version" {
                            Answer(stream).json(200, &json!({"gitVersion": "v1.37.0"}));
                            return;
                        }
                        requests.lock().unwrap().push(request.clone());
                        answer(&request, Answer(stream));
                    });
                }
            }
        });
        Self {
            folder: tempfile::tempdir().unwrap(),
            address,
            requests,
        }
    }

    /// Connects to the server without credentials.
    pub fn connect(&self) -> Cluster {
        self.connect_as(&json!({}))
    }

    /// Connects to the server with the settings of a user.
    pub fn connect_as(&self, user: &Value) -> Cluster {
        let context = write_context(self.folder.path(), &self.address, user);
        let environment = environment(self.folder.path());
        Cluster::connect(&context, &environment, false, &Control::default()).unwrap()
    }

    /// Returns the requests except those for the version.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}
