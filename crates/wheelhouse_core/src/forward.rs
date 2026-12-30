//! Forwards ports of this computer to pods.

use std::{
    collections::HashSet,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt as _;
use kube::{Api, api::Portforwarder};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _, split},
    net::{TcpListener, TcpStream},
    sync::watch as state,
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    Collection, Error, WatchState,
    connection::Connection,
    object::Object,
    pods::{Selection, readiness, target_port},
    resource::{ObjectRef, ResourceType},
    updates::{Pending, Receiver, Sender, channel},
    watch::{Objects, watch},
};

/// The buffer of each direction of a connection, in bytes.
const BUFFER_SIZE: usize = 64 * 1024;
/// The time for which a new connection waits for a pod, for example during a
/// rollout.
const POD_TIMEOUT: Duration = Duration::from_secs(30);
/// The number of attempts to reach a pod for a new connection.
const ATTEMPTS: u32 = 5;
const ATTEMPT_PAUSE: Duration = Duration::from_millis(500);
/// A program can close its sending direction, and still wait for the answer. The
/// connection ends after this time without an answer.
const HALF_CLOSED_TIMEOUT: Duration = Duration::from_secs(10);
/// The pause after an error of the operating system, such as too many open files.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// The state of a forwarded port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardStatus {
    /// The pod that receives new connections. `None` means that no pod is ready.
    /// New connections wait for one for a short time.
    pub pod: Option<String>,
    /// The number of open connections.
    pub connections: usize,
    /// The number of bytes that went to the pods.
    pub sent: u64,
    /// The number of bytes that came from the pods.
    pub received: u64,
    /// The last problem. A successful connection removes it.
    pub problem: Option<Error>,
}

/// The status that waits for the app.
struct Status {
    status: ForwardStatus,
    is_new: bool,
}

impl Pending for Status {
    type Update = ForwardStatus;

    fn take(&mut self) -> Option<ForwardStatus> {
        std::mem::take(&mut self.is_new).then(|| self.status.clone())
    }
}

/// The pod behind a forwarded port.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    name: String,
    uid: String,
    port: u16,
}

#[derive(Default)]
struct Pods {
    /// The pod for new connections.
    target: Option<Target>,
    /// The identifiers of all pods that run.
    running: HashSet<String>,
}

struct Shared {
    connection: Arc<Connection>,
    namespace: String,
    sender: Sender<Status>,
    pods: state::Sender<Pods>,
}

impl Shared {
    fn update(&self, change: impl FnOnce(&mut ForwardStatus)) {
        self.sender.update(|status| {
            change(&mut status.status);
            status.is_new = true;
        });
    }
}

/// Selects the port of a pod.
enum Port {
    Number(u16),
    /// The port in the specification of a service.
    Service(Value),
}

impl Port {
    fn of(&self, pod: &Object) -> Option<u16> {
        match self {
            Self::Number(port) => Some(*port),
            Self::Service(port) => target_port(port, pod),
        }
    }
}

/// Opens a port of this computer. The caller must run the returned task.
///
/// Only programs of this computer can connect to the port.
pub(crate) async fn forward(
    connection: Arc<Connection>,
    object: &ObjectRef,
    port: u16,
    local_port: Option<u16>,
) -> Result<
    (
        SocketAddr,
        impl Future<Output = ()> + Send + 'static + use<>,
        Receiver<impl Pending<Update = ForwardStatus> + use<>>,
    ),
    Error,
> {
    let selection = Selection::of(&connection, object).await?;
    let port = match object.resource.is("", "Service") {
        true => Port::Service(service_port(&connection.object(object).await?, port)?),
        false => Port::Number(port),
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, local_port.unwrap_or_default()));
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| bind_error(&error, address))?;
    let address = listener.local_addr()?;
    let (sender, receiver) = channel(Status {
        status: ForwardStatus {
            pod: None,
            connections: 0,
            sent: 0,
            received: 0,
            problem: None,
        },
        is_new: true,
    });
    let shared = Arc::new(Shared {
        namespace: object.namespace().unwrap_or_default().to_owned(),
        connection,
        sender,
        pods: state::Sender::default(),
    });
    let task = async move {
        shared.update(|_| ());
        tokio::join!(
            shared.sender.pace(),
            choose_pods(&shared, selection, &port),
            accept(&shared, listener),
        );
    };
    Ok((address, task, receiver))
}

fn bind_error(error: &io::Error, address: SocketAddr) -> Error {
    let port = address.port();
    match error.kind() {
        io::ErrorKind::AddrInUse => Error::NotPossible(format!(
            "Another program uses the port {port}. Select another port"
        )),
        io::ErrorKind::PermissionDenied => Error::NotPossible(format!(
            "macOS reserves the port {port}. Select a port above 1023"
        )),
        _ => Error::Io(error.to_string()),
    }
}

fn service_port(service: &Object, port: u16) -> Result<Value, Error> {
    let ports = service.json()["spec"]["ports"].as_array();
    let mut ports = ports.into_iter().flatten();
    ports
        .find(|service_port| service_port["port"] == port)
        .cloned()
        .ok_or_else(|| {
            Error::NotPossible(format!(
                "The service {:?} has no port {port}",
                service.name()
            ))
        })
}

/// Follows the pods of the object, and selects one. The function never ends.
async fn choose_pods(shared: &Shared, selection: Selection, port: &Port) {
    let resource = ResourceType::pods();
    let format = Objects::of(&resource);
    let connection = shared.connection.clone();
    let (task, receiver) = watch(connection, format, &resource, &selection.query);
    let mut updates = receiver.with_session(None);
    let choose = async {
        let mut pods = Collection::default();
        while let Some(update) = updates.next().await {
            pods.apply(update);
            if let WatchState::Interrupted(error) = pods.state() {
                shared.update(|status| status.problem = Some(error.clone()));
            }
            let current = shared.pods.borrow().target.clone();
            let target = select(pods.items(), current.as_ref(), port);
            let running = pods.items().iter().filter(|pod| readiness(pod).is_some());
            let running = running.map(|pod| pod.uid().to_owned()).collect();
            let name = target.as_ref().map(|target| target.name.clone());
            shared.pods.send_replace(Pods { target, running });
            shared.sender.update(|status| {
                status.is_new |= status.status.pod != name;
                status.status.pod = name;
            });
        }
    };
    tokio::join!(task, choose);
}

/// Selects a pod. Keeps the current one as long as possible, and prefers pods that
/// are ready.
fn select(pods: &[Arc<Object>], current: Option<&Target>, port: &Port) -> Option<Target> {
    let candidates = pods.iter().filter_map(|pod| {
        let is_ready = readiness(pod)?;
        let target = Target {
            name: pod.name().to_owned(),
            uid: pod.uid().to_owned(),
            port: port.of(pod)?,
        };
        let is_current = Some(&target) == current;
        Some(((is_ready, is_current), target))
    });
    candidates
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, target)| target)
}

/// Accepts the connections of local programs. The function never ends.
async fn accept(shared: &Arc<Shared>, listener: TcpListener) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    connections.spawn(serve(shared.clone(), stream));
                }
                Err(error) => {
                    shared.update(|status| status.problem = Some(error.into()));
                    sleep(ACCEPT_PAUSE).await;
                }
            },
            // The set must forget the finished connections.
            Some(_) = connections.join_next() => {}
        }
    }
}

/// Counts an open connection.
struct Counted<'a>(&'a Shared);

impl<'a> Counted<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.update(|status| status.connections += 1);
        Self(shared)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.update(|status| status.connections -= 1);
    }
}

async fn serve(shared: Arc<Shared>, stream: TcpStream) {
    let _counted = Counted::new(&shared);
    let result = match open(&shared).await {
        Ok((target, forwarder)) => transfer(&shared, stream, &target, forwarder).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        shared.update(|status| status.problem = Some(error));
    }
}

/// A connection to a pod. The kube crate continues it after a drop.
struct Forwarder(Portforwarder);

impl Drop for Forwarder {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Connects to the current pod. Tries again, because the pod can end at any time.
async fn open(shared: &Shared) -> Result<(Target, Forwarder), Error> {
    let mut pods = shared.pods.subscribe();
    let mut attempt = 1;
    loop {
        let target = timeout(POD_TIMEOUT, pods.wait_for(|pods| pods.target.is_some()))
            .await
            .ok()
            .and_then(|pods| pods.ok()?.target.clone())
            .ok_or_else(|| Error::TimedOut("No pod became ready for the connection".to_owned()))?;
        let (name, ports) = (&target.name, [target.port]);
        let open = |pods: Api<_>| async move { pods.portforward(name, &ports).await };
        match shared.connection.open(&shared.namespace, open).await {
            Ok(forwarder) => return Ok((target, Forwarder(forwarder))),
            Err(error) if attempt == ATTEMPTS => return Err(error),
            Err(_) => attempt += 1,
        }
        sleep(ATTEMPT_PAUSE).await;
    }
}

/// Copies the data until one side ends the connection.
async fn transfer(
    shared: &Shared,
    stream: TcpStream,
    target: &Target,
    mut forwarder: Forwarder,
) -> Result<(), Error> {
    let (Some(pod), Some(problem)) = (
        forwarder.0.take_stream(target.port),
        forwarder.0.take_error(target.port),
    ) else {
        return Ok(());
    };
    let (mut pod_reader, mut pod_writer) = split(pod);
    let (mut reader, mut writer) = stream.into_split();
    let (activity, mut activities) = state::channel(());
    let send = async {
        let mut buffer = vec![0; BUFFER_SIZE];
        while let Ok(length @ 1..) = reader.read(&mut buffer).await {
            if pod_writer.write_all(&buffer[..length]).await.is_err() {
                break;
            }
            shared.update(|status| status.sent += length as u64);
        }
        // The kube crate ends both directions with the writer, so it stays open.
        while matches!(
            timeout(HALF_CLOSED_TIMEOUT, activities.changed()).await,
            Ok(Ok(()))
        ) {}
    };
    let receive = async {
        let mut buffer = vec![0; BUFFER_SIZE];
        while let Ok(length @ 1..) = pod_reader.read(&mut buffer).await {
            if writer.write_all(&buffer[..length]).await.is_err() {
                break;
            }
            activity.send_replace(());
            shared.update(|status| {
                status.received += length as u64;
                status.problem = None;
            });
        }
        let _ = writer.shutdown().await;
    };
    let mut pods = shared.pods.subscribe();
    let gone = pods.wait_for(|pods| !pods.running.contains(&target.uid));
    tokio::select! {
        // The explanation of a failure arrives before the end of the data.
        biased;
        Some(message) = problem => Err(Error::NotPossible(format!(
            "The pod {:?} does not accept the connection: {}",
            target.name,
            message.trim()
        ))),
        () = receive => Ok(()),
        () = send => Ok(()),
        _ = gone => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn pod(name: &str, phase: &str, is_ready: bool) -> Arc<Object> {
        let status = if is_ready { "True" } else { "False" };
        let pod = json!({
            "apiVersion": "v1", "kind": "Pod", "metadata": {"name": name, "uid": name},
            "status": {"phase": phase, "conditions": [{"type": "Ready", "status": status}]},
        });
        Arc::new(Object::new(pod).unwrap())
    }

    #[test]
    fn a_connection_stays_with_its_pod() {
        let choose = |pods: &[Arc<Object>], current: Option<&Target>| {
            select(pods, current, &Port::Number(80))
        };
        let pods = [
            pod("a", "Pending", false),
            pod("b", "Running", true),
            pod("c", "Running", false),
            pod("d", "Running", true),
        ];
        assert_eq!(choose(&pods[..1], None), None);
        let c = choose(&pods[..3][2..], None).unwrap();
        assert_eq!(c.name, "c");
        let b = choose(&pods[..3], Some(&c)).unwrap();
        assert_eq!(b.name, "b");
        assert_eq!(choose(&pods, Some(&b)), Some(b));
    }

    #[test]
    fn a_service_must_have_the_port() {
        let service = Object::new(json!({
            "apiVersion": "v1", "kind": "Service", "metadata": {"name": "web"},
            "spec": {"ports": [{"port": 80, "targetPort": "http"}]},
        }))
        .unwrap();
        assert_eq!(service_port(&service, 80).unwrap()["targetPort"], "http");
        assert_eq!(
            service_port(&service, 81).unwrap_err().to_string(),
            "The service \"web\" has no port 81"
        );
    }
}
