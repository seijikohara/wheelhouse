//! Removes all pods from a node.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::{
    Change, Control, Error, ReviewedChange,
    changes::perform,
    check::Check,
    connection::Connection,
    object::Object,
    request::Call,
    resource::{ObjectRef, ResourceType},
    watch::{Objects, Query, list},
};

/// The annotation of a pod that a file on the node describes.
const MIRROR: &str = "kubernetes.io/config.mirror";
/// The time between two looks at the remaining pods.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// The pause after an eviction that a disruption budget forbids. `kubectl` uses the
/// same time.
const BLOCKED_PAUSE: Duration = Duration::from_secs(5);
/// The time without a complete answer of the cluster that ends a drain. The restart of
/// an API server and a change of the network take less time.
const LONGEST_OUTAGE: Duration = Duration::from_mins(2);
/// The number of evictions at the same time.
const PARALLEL_EVICTIONS: usize = 8;
/// The HTTP status of an eviction that a disruption budget forbids.
const TOO_MANY_REQUESTS: u16 = 429;

/// Selects the pods that a drain can delete.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainOptions {
    /// The time that the programs have for their end, in seconds. `None` selects the
    /// time of each pod.
    pub grace_seconds: Option<u32>,
    /// Whether to delete pods with data in `emptyDir` volumes. The data is lost.
    pub deletes_local_data: bool,
    /// Whether to delete pods that no other object starts again.
    pub deletes_unmanaged: bool,
}

/// A pod that a drain deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainPod {
    /// The pod.
    pub pod: ObjectRef,
    /// Whether the pod has data in `emptyDir` volumes.
    pub has_local_data: bool,
    /// Whether no other object starts the pod again.
    pub is_unmanaged: bool,
    pub(crate) uid: String,
}

/// A node with the pods that a drain deletes, as the user saw them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainPlan {
    /// The pods. The pods of daemon sets and the pods that the node itself starts stay.
    pub pods: Vec<DrainPod>,
    /// The answers of the API server to the evictions, in the order of the pods. The API
    /// server checks each eviction alone, so a disruption budget can allow each of them,
    /// but not all at the same time.
    pub checks: Vec<Check>,
    pub(crate) node: Object,
}

impl DrainPlan {
    /// Returns the name of the node.
    pub fn node(&self) -> &str {
        self.node.name()
    }
}

/// The state of a drain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainProgress {
    /// The number of all pods.
    pub total: usize,
    /// The pods that still run.
    pub remaining: Vec<RemainingPod>,
}

/// A pod that a drain did not delete yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemainingPod {
    /// The pod.
    pub pod: ObjectRef,
    /// The disruption budget that forbids the eviction at the moment. `None` means
    /// that the pod ends.
    pub blocked_by: Option<String>,
}

/// Reads a node and the pods that a drain deletes.
pub(crate) async fn plan(connection: &Connection, node: &str) -> Result<DrainPlan, Error> {
    let node = ObjectRef::new(ResourceType::nodes(), None, node);
    let node = connection.object(&node).await?;
    let pods = pods_to_drain(connection, node.name()).await?;
    let checks = stream::iter(&pods)
        .map(|pod| check_eviction(connection, pod))
        .buffered(PARALLEL_EVICTIONS)
        .collect()
        .await;
    Ok(DrainPlan { pods, checks, node })
}

/// Checks the permission, the disruption budgets, and the admission of an eviction.
async fn check_eviction(connection: &Connection, pod: &DrainPod) -> Check {
    let eviction = eviction(pod, &DrainOptions::default());
    let call = Call::post(pod.pod.subresource("eviction"), &eviction).dry_run(true);
    match connection.value(&call).await {
        // The drain has nothing to do for a pod that disappeared.
        Err(Error::NotFound(_) | Error::Conflict { .. }) => Check::Accepted,
        // The status of a disruption budget also means that the API server is busy.
        Err(error @ Error::Rejected { code, .. }) if code == TOO_MANY_REQUESTS => {
            Check::Refused(error)
        }
        result => Check::of(result),
    }
}

async fn pods_to_drain(connection: &Connection, node: &str) -> Result<Vec<DrainPod>, Error> {
    let pods = pods_on(connection, node).await?;
    Ok(pods.iter().filter_map(DrainPod::read).collect())
}

async fn pods_on(connection: &Connection, node: &str) -> Result<Vec<Object>, Error> {
    let resource = ResourceType::pods();
    let query = Query::default().with_fields(format!("spec.nodeName={node}"));
    list(connection, &Objects::of(&resource), &resource, &query).await
}

impl DrainPod {
    fn read(pod: &Object) -> Option<Self> {
        let json = pod.json();
        let owners = pod.owners();
        let controller = owners.iter().find(|owner| owner.is_controller);
        let has_ended = ["Succeeded", "Failed"].contains(&json["status"]["phase"].as_str()?);
        let is_mirror = json["metadata"]["annotations"][MIRROR].is_string();
        let is_daemon = controller.is_some_and(|owner| owner.kind == "DaemonSet");
        if is_mirror || (is_daemon && !has_ended) {
            return None;
        }
        let mut volumes = json["spec"]["volumes"].as_array().into_iter().flatten();
        Some(Self {
            pod: ObjectRef::new(ResourceType::pods(), pod.namespace(), pod.name()),
            has_local_data: !has_ended && volumes.any(|volume| volume["emptyDir"].is_object()),
            is_unmanaged: !has_ended && controller.is_none(),
            uid: pod.uid().to_owned(),
        })
    }
}

/// Fails if the user did not allow the deletion of a pod.
fn check(pods: &[DrainPod], plan: &DrainPlan, options: &DrainOptions) -> Result<(), Error> {
    let names = |is_obstacle: &dyn Fn(&DrainPod) -> bool| {
        let obstacles = pods.iter().filter(|pod| is_obstacle(pod));
        let names = obstacles.map(|pod| pod.pod.name().to_owned());
        names.collect::<Vec<_>>().join(", ")
    };
    let local = names(&|pod| pod.has_local_data);
    if !options.deletes_local_data && !local.is_empty() {
        return Err(Error::NotPossible(format!(
            "These pods would lose data on the node: {local}. Allow the loss, or move the data"
        )));
    }
    let unmanaged = names(&|pod| pod.is_unmanaged);
    if !options.deletes_unmanaged && !unmanaged.is_empty() {
        return Err(Error::NotPossible(format!(
            "No object starts these pods again: {unmanaged}. Allow their deletion, or delete them"
        )));
    }
    // The user allowed the deletion only of the pods in the plan.
    let is_new = |pod: &DrainPod| plan.pods.iter().all(|known| known.uid != pod.uid);
    let new = names(&|pod| pod.is_unmanaged && is_new(pod));
    if !new.is_empty() {
        return Err(Error::Outdated(format!(
            "No object starts these pods again, and they appeared after your review: {new}"
        )));
    }
    Ok(())
}

/// Forbids new pods on a node, and evicts the present ones. An eviction respects the
/// disruption budgets.
pub(crate) async fn drain(
    connection: &Connection,
    plan: &DrainPlan,
    options: &DrainOptions,
    control: &Control,
    report: impl FnMut(DrainProgress),
) -> Result<(), Error> {
    let mut drain = Drain {
        connection,
        plan,
        options,
        outage: Outage::default(),
        waiting: Vec::new(),
    };
    control.limit(drain.close_node()).await?;
    // From now on, each error must tell the state of the node.
    let result = control.limit(drain.evict_all(report)).await;
    result.map_err(|error| Error::DrainStopped {
        node: plan.node().to_owned(),
        remaining: drain.remaining(),
        error: match error {
            // The remaining pods already have this doubt.
            Error::Unconfirmed(error) => error,
            error => Box::new(error),
        },
    })
}

struct Drain<'a> {
    connection: &'a Connection,
    plan: &'a DrainPlan,
    options: &'a DrainOptions,
    outage: Outage,
    waiting: Vec<Waiting>,
}

impl Drain<'_> {
    /// Forbids new pods. An error of the first request ends the drain at once, because
    /// nothing changed yet.
    async fn close_node(&mut self) -> Result<(), Error> {
        let node = self.plan.node();
        let pods = pods_to_drain(self.connection, node).await?;
        check(&pods, self.plan, self.options)?;
        let cordon = Change::SetSchedulable {
            node: node.to_owned(),
            is_schedulable: false,
        };
        let seen = vec![Some(self.plan.node.clone())];
        let cordon = ReviewedChange::new(cordon, seen, Vec::new());
        let mut is_in_doubt = false;
        while let Err(error) = perform(self.connection, "", &cordon).await {
            is_in_doubt |= matches!(error, Error::Unconfirmed(_));
            self.outage.tolerate(error).map_err(|error| match error {
                Error::Unconfirmed(_) => error,
                // An earlier request can have closed the node.
                error if is_in_doubt => Error::Unconfirmed(Box::new(error)),
                error => error,
            })?;
            sleep(CHECK_INTERVAL).await;
        }
        self.outage.end();
        self.waiting = pods.into_iter().map(Waiting::new).collect();
        Ok(())
    }

    async fn evict_all(&mut self, mut report: impl FnMut(DrainProgress)) -> Result<(), Error> {
        // A pod could start before the change of the node.
        let pods = loop {
            match pods_to_drain(self.connection, self.plan.node()).await {
                Ok(pods) => break pods,
                Err(error) => self.outage.tolerate(error)?,
            }
            sleep(CHECK_INTERVAL).await;
        };
        self.waiting = pods.iter().cloned().map(Waiting::new).collect();
        check(&pods, self.plan, self.options)?;
        loop {
            self.evict_due().await?;
            report(DrainProgress {
                total: pods.len(),
                remaining: self.remaining(),
            });
            if self.waiting.is_empty() {
                return Ok(());
            }
            sleep(CHECK_INTERVAL).await;
        }
    }

    /// Requests the evictions that are due, and forgets the pods that ended. A repeated
    /// request is safe, because it names the identifier of the pod.
    async fn evict_due(&mut self) -> Result<(), Error> {
        let mut is_complete = true;
        let now = Instant::now();
        let due = self.waiting.iter_mut().filter(|pod| pod.is_due(now));
        let mut evictions = stream::iter(due)
            .map(|pod| pod.evict(self.connection, self.options))
            .buffer_unordered(PARALLEL_EVICTIONS);
        while let Some(result) = evictions.next().await {
            if let Err(error) = result {
                self.outage.tolerate(error)?;
                is_complete = false;
            }
        }
        drop(evictions);
        match pods_on(self.connection, self.plan.node()).await {
            Ok(pods) => {
                let present: HashSet<&str> = pods.iter().map(Object::uid).collect();
                self.waiting
                    .retain(|waiting| present.contains(&*waiting.pod.uid));
            }
            Err(error) => {
                self.outage.tolerate(error)?;
                is_complete = false;
            }
        }
        if is_complete {
            self.outage.end();
        }
        Ok(())
    }

    fn remaining(&self) -> Vec<RemainingPod> {
        self.waiting.iter().map(Waiting::progress).collect()
    }
}

/// The time in which the cluster does not answer all requests.
#[derive(Default)]
struct Outage {
    start: Option<Instant>,
}

impl Outage {
    /// Accepts a temporary error until the outage takes too long. Returns each other
    /// error.
    fn tolerate(&mut self, error: Error) -> Result<(), Error> {
        let start = *self.start.get_or_insert_with(Instant::now);
        if error.is_temporary() && start.elapsed() < LONGEST_OUTAGE {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn end(&mut self) {
        self.start = None;
    }
}

/// A pod that still runs.
struct Waiting {
    pod: DrainPod,
    state: Eviction,
}

enum Eviction {
    New,
    Blocked {
        reason: String,
        until: Instant,
    },
    /// The pod ends.
    Accepted,
}

impl Waiting {
    fn new(pod: DrainPod) -> Self {
        Self {
            pod,
            state: Eviction::New,
        }
    }

    fn is_due(&self, now: Instant) -> bool {
        match &self.state {
            Eviction::New => true,
            Eviction::Blocked { until, .. } => *until <= now,
            Eviction::Accepted => false,
        }
    }

    fn progress(&self) -> RemainingPod {
        RemainingPod {
            pod: self.pod.pod.clone(),
            blocked_by: match &self.state {
                Eviction::Blocked { reason, .. } => Some(reason.clone()),
                _ => None,
            },
        }
    }

    async fn evict(
        &mut self,
        connection: &Connection,
        options: &DrainOptions,
    ) -> Result<(), Error> {
        let pod = &self.pod.pod;
        let eviction = eviction(&self.pod, options);
        let call = Call::post(pod.subresource("eviction"), &eviction);
        self.state = match connection.value(&call).await {
            Ok(_) | Err(Error::NotFound(_)) => Eviction::Accepted,
            // Another pod has the name, or the budget changed at the same time.
            Err(Error::Conflict { .. }) => Eviction::New,
            Err(Error::Rejected {
                code: TOO_MANY_REQUESTS,
                message,
            }) => Eviction::Blocked {
                reason: message,
                until: Instant::now() + BLOCKED_PAUSE,
            },
            Err(error) => return Err(error),
        };
        Ok(())
    }
}

fn eviction(pod: &DrainPod, options: &DrainOptions) -> Value {
    let mut delete = json!({"preconditions": {"uid": pod.uid}});
    if let Some(seconds) = options.grace_seconds {
        delete["gracePeriodSeconds"] = seconds.into();
    }
    json!({
        "apiVersion": "policy/v1",
        "kind": "Eviction",
        "metadata": {"name": pod.pod.name(), "namespace": pod.pod.namespace()},
        "deleteOptions": delete,
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use super::*;
    use crate::testing::{FakeServer, Request};

    /// The answer of a server that has a problem.
    enum Reply {
        Normal,
        /// The request has its effect, but the connection ends before the answer.
        Lost,
        /// The request has no effect.
        Code(u16),
    }

    /// Starts a cluster with one pod on a node. `reply` gets each request with the
    /// number of equal requests before it. A check of an eviction does not count.
    fn serve(reply: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> FakeServer {
        const NODE: &str = "/api/v1/nodes/node-a";
        const PODS: &str = "/api/v1/pods";
        const EVICTION: &str = "/api/v1/namespaces/shop/pods/web/eviction";
        let node = json!({"apiVersion": "v1", "kind": "Node",
                          "metadata": {"name": "node-a", "uid": "node"}});
        let pod = json!({"metadata": {"name": "web", "namespace": "shop", "uid": "pod",
                                      "ownerReferences": [{"kind": "ReplicaSet", "controller": true}]},
                         "status": {"phase": "Running"}});
        let state = Mutex::new((HashMap::new(), vec![pod]));
        FakeServer::start(move |request, answer| {
            if request.query == "dryRun=All" {
                let status = json!({"kind": "Status", "status": "Success"});
                return answer.json(200, &status);
            }
            let mut state = state.lock().unwrap();
            let (counts, pods) = &mut *state;
            let kind = (request.method.clone(), request.path.clone());
            let count = counts.entry(kind).or_insert(0);
            let reply = reply(request, *count);
            *count += 1;
            if let Reply::Code(code) = reply {
                let status = json!({"kind": "Status", "message": "the reason", "code": code});
                return answer.json(code, &status);
            }
            let body = match (&*request.method, &*request.path) {
                ("GET" | "PATCH", NODE) => node.clone(),
                ("GET", PODS) => json!({"apiVersion": "v1", "kind": "PodList",
                                        "metadata": {"resourceVersion": "1"}, "items": pods}),
                ("POST", EVICTION) => {
                    pods.clear();
                    json!({"kind": "Status", "status": "Success"})
                }
                other => panic!("{other:?}"),
            };
            if matches!(reply, Reply::Normal) {
                answer.json(200, &body);
            }
        })
    }

    fn remaining(blocked_by: Option<&str>) -> Vec<RemainingPod> {
        vec![RemainingPod {
            pod: ObjectRef::new(ResourceType::pods(), Some("shop"), "web"),
            blocked_by: blocked_by.map(str::to_owned),
        }]
    }

    #[test]
    fn a_drain_continues_after_an_interruption() {
        let server = serve(|request, count| match (&*request.method, count) {
            // The first list belongs to the plan, and the second one to the first check.
            ("PATCH", 0) | ("POST", 1) => Reply::Lost,
            ("GET", 2 | 4) if request.path.ends_with("/pods") => Reply::Lost,
            ("POST", 0) => Reply::Code(503),
            _ => Reply::Normal,
        });
        let cluster = server.connect();
        let control = Control::default();
        let plan = cluster.pods_to_drain("node-a", &control).unwrap();
        let mut last = None;
        let result = cluster.drain(&plan, &DrainOptions::default(), &control, |progress| {
            last = Some(progress);
        });
        assert_eq!(result, Ok(()));
        let done = DrainProgress {
            total: 1,
            remaining: Vec::new(),
        };
        assert_eq!(last, Some(done));
        let requests = server.requests();
        let count = |method: &str| requests.iter().filter(|it| it.method == method).count();
        // The first request with POST is the check of the plan.
        assert_eq!((count("PATCH"), count("POST")), (2, 3));
    }

    #[test]
    fn a_plan_shows_the_evictions_that_the_cluster_refuses() {
        let codes = [("web", 429), ("db", 403), ("gone", 404), ("api", 201)];
        let server = FakeServer::start(move |request, answer| {
            if request.path == "/api/v1/nodes/node-a" {
                let metadata = json!({"name": "node-a"});
                let node = json!({"apiVersion": "v1", "kind": "Node", "metadata": metadata});
                return answer.json(200, &node);
            }
            if request.method == "GET" {
                let pods = codes.map(|(name, _)| {
                    json!({"metadata": {"name": name, "namespace": "shop", "uid": name},
                           "status": {"phase": "Running"}})
                });
                let list = json!({"apiVersion": "v1", "kind": "PodList",
                                  "metadata": {"resourceVersion": "1"}, "items": pods});
                return answer.json(200, &list);
            }
            assert_eq!(request.query, "dryRun=All");
            let name = request.path.split('/').nth(6).unwrap();
            let (_, code) = codes.iter().find(|(pod, _)| *pod == name).unwrap();
            answer.json(*code, &json!({"kind": "Status", "message": "the reason"}));
        });
        let cluster = server.connect();
        // The protection allows a question.
        cluster.set_protected(true);
        let plan = cluster.pods_to_drain("node-a", &Control::default());
        let reason = "the reason".to_owned();
        assert_eq!(
            plan.unwrap().checks,
            [
                Check::Refused(Error::Rejected {
                    code: 429,
                    message: reason.clone()
                }),
                Check::Refused(Error::Forbidden(reason)),
                Check::Accepted,
                Check::Accepted,
            ]
        );
    }

    #[test]
    fn a_long_outage_ends_a_drain() {
        let interruption = || Error::Unreachable {
            server: "a".to_owned(),
            message: "b".to_owned(),
        };
        let mut outage = Outage::default();
        assert_eq!(outage.tolerate(interruption()), Ok(()));
        outage.start = Instant::now().checked_sub(LONGEST_OUTAGE);
        assert_eq!(outage.tolerate(interruption()), Err(interruption()));
        outage.end();
        let unconfirmed = Error::Unconfirmed(Box::new(interruption()));
        assert_eq!(outage.tolerate(unconfirmed), Ok(()));
        // The server rejects a repetition for the same reason.
        let error = Error::Forbidden("c".to_owned());
        assert_eq!(outage.tolerate(error.clone()), Err(error));
    }

    #[test]
    fn a_stopped_drain_names_the_state_of_the_node() {
        let stopped = |blocked_by, error| {
            Err(Error::DrainStopped {
                node: "node-a".to_owned(),
                remaining: remaining(blocked_by),
                error: Box::new(error),
            })
        };
        let drain = |server: &FakeServer, is_canceled: bool| {
            let cluster = server.connect();
            let control = Control::default();
            let plan = cluster.pods_to_drain("node-a", &control).unwrap();
            cluster.drain(&plan, &DrainOptions::default(), &control, |_| {
                assert!(is_canceled);
                control.cancel();
            })
        };
        let evictions = |code| {
            serve(move |request, _| match &*request.method {
                "POST" => Reply::Code(code),
                _ => Reply::Normal,
            })
        };
        // The user stops a drain that waits for a disruption budget.
        assert_eq!(
            drain(&evictions(429), true),
            stopped(Some("the reason"), Error::Canceled)
        );
        // A repetition does not solve a missing permission.
        let forbidden = Error::Forbidden("the reason".to_owned());
        assert_eq!(
            drain(&evictions(403), false),
            stopped(None, forbidden.clone())
        );

        // The node is still open.
        let server = serve(|request, _| match &*request.method {
            "PATCH" => Reply::Code(403),
            _ => Reply::Normal,
        });
        assert_eq!(drain(&server, false), Err(forbidden));
    }

    fn read(metadata: &Value, content: &Value) -> Option<DrainPod> {
        let mut pod = json!({"apiVersion": "v1", "kind": "Pod", "metadata": metadata,
                             "status": {"phase": "Running"}});
        pod["metadata"]["name"] = "a".into();
        pod["metadata"]["uid"] = metadata.to_string().into();
        for (name, value) in content.as_object().unwrap() {
            pod[name] = value.clone();
        }
        DrainPod::read(&Object::new(pod).unwrap())
    }

    #[test]
    fn some_pods_stay_or_need_a_permission() {
        let owned_by =
            |kind: &str| json!({"ownerReferences": [{"kind": kind, "controller": true}]});
        let none = json!({});
        assert_eq!(read(&owned_by("DaemonSet"), &none), None);
        let mirror = json!({"annotations": {MIRROR: "hash"}});
        assert_eq!(read(&mirror, &none), None);

        let volumes = json!({"spec": {"volumes": [{"name": "tmp", "emptyDir": {}}]}});
        let managed = read(&owned_by("ReplicaSet"), &volumes).unwrap();
        assert!(managed.has_local_data && !managed.is_unmanaged);
        let single = read(&json!({}), &none).unwrap();
        assert!(!single.has_local_data && single.is_unmanaged);
        // A pod that ended has nothing to lose.
        let ended = read(&json!({}), &json!({"status": {"phase": "Succeeded"}})).unwrap();
        assert!(!ended.is_unmanaged);

        let mut options = DrainOptions::default();
        let plan = |pods: &[DrainPod]| DrainPlan::invented("node", pods.to_vec());
        assert_eq!(check(&[ended], &plan(&[]), &options), Ok(()));
        let pods = [managed.clone(), single];
        let known = plan(&pods);
        assert!(
            check(&pods, &known, &options)
                .unwrap_err()
                .to_string()
                .contains("lose data")
        );
        options.deletes_local_data = true;
        assert!(
            check(&pods, &known, &options)
                .unwrap_err()
                .to_string()
                .contains("starts these")
        );
        options.deletes_unmanaged = true;
        assert_eq!(check(&pods, &known, &options), Ok(()));
        // The user did not see the last pod.
        assert!(matches!(
            check(&pods, &plan(&[managed]), &options),
            Err(Error::Outdated(_))
        ));
    }
}
