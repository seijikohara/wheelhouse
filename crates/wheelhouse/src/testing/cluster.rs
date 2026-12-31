//! A cluster in the memory.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
};

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::{StreamExt as _, stream};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use wheelhouse_core::{
    Action, Amounts, Change, Changed, Check, ClusterVersion, Control, DebugOptions, DrainOptions,
    DrainPlan, DrainPod, DrainProgress, Error, Event, ForwardStatus, LogQuery, LogUpdate,
    Measurement, Namespaces, Notice, Object, ObjectKey, ObjectRef, PermissionRule, Permissions,
    Query, Release, ReleaseContent, ReleaseStore, ReleaseUpgrade, Releases, Resource, ResourceType,
    ReviewedChange, ReviewedUpgrade, Revision, Row, Section, ShellEvent, ShellOptions, Update,
    WatchState, WindowSize,
};

use super::{changes, lock, logs, tables};
use crate::engine::{Api, Keyboard, OpenShell, Stream};

/// Sends the changes of the objects to one stream.
enum Watcher {
    Table(ResourceType, Query, UnboundedSender<Update<Row>>),
    Objects(ResourceType, Query, UnboundedSender<Update<Object>>),
}

#[derive(Default)]
struct State {
    context: String,
    is_protected: bool,
    /// The time at which the protection returns.
    allowed_until: Option<Timestamp>,
    objects: Vec<Object>,
    watchers: Vec<Watcher>,
    calls: Vec<String>,
    /// The changes whose effect the user saw.
    previews: Vec<String>,
    /// The questions about the effects of changes.
    questions: Vec<Control>,
    upgrades: Vec<ReleaseUpgrade>,
    forbidden: Vec<&'static str>,
    /// The types that the user cannot change in a namespace.
    forbidden_in: Vec<(&'static str, &'static str)>,
    /// Whether the pods have files that a drain deletes.
    has_local_data: bool,
    /// The revisions of Helm releases whose secrets have a wrong content.
    damaged_releases: Vec<(&'static str, u32)>,
    /// The names of the releases that both stores contain.
    copied_releases: Vec<&'static str>,
    /// The errors of the next changes by the text of the call.
    failures: HashMap<String, Error>,
    /// The end of the sign-in, if Helm cannot renew it.
    sign_in_end: Option<Timestamp>,
    /// The answers to the checks of a deletion or of an eviction by the name of the object.
    checks: HashMap<String, Check>,
    /// What the user must know about the next manifests.
    notices: Vec<Notice>,
    /// The number of the measurements of pods and of nodes.
    measurements: (usize, usize),
    /// The reason why no watch receives objects.
    interruption: Option<Error>,
}

/// A cluster that keeps its objects in the memory.
pub struct InventedCluster {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for InventedCluster {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("InventedCluster").finish()
    }
}

impl InventedCluster {
    pub fn new(objects: Vec<Value>) -> Self {
        let objects = objects
            .into_iter()
            .filter_map(|json| Object::new(json).ok());
        Self {
            state: Arc::new(Mutex::new(State {
                objects: objects.collect(),
                ..State::default()
            })),
        }
    }

    pub(super) fn connect(&self, context: &str, is_protected: bool) {
        let mut state = lock(&self.state);
        context.clone_into(&mut state.context);
        state.is_protected = is_protected;
        state.allowed_until = None;
    }

    /// Returns the calls that changed something or started a program.
    pub fn calls(&self) -> Vec<String> {
        lock(&self.state).calls.clone()
    }

    /// Adds a release with the same name to the other store.
    pub fn copy_release(&self, name: &'static str) {
        lock(&self.state).copied_releases.push(name);
    }

    /// Returns the upgrades that Helm performed.
    pub fn upgrades(&self) -> Vec<ReleaseUpgrade> {
        lock(&self.state).upgrades.clone()
    }

    /// Returns the changes whose effect the app asked for.
    pub fn previews(&self) -> Vec<String> {
        lock(&self.state).previews.clone()
    }

    /// Forgets the calls and the previews until now.
    pub fn forget_calls(&self) {
        let mut state = lock(&self.state);
        state.calls.clear();
        state.previews.clear();
    }

    pub fn is_protected(&self) -> bool {
        lock(&self.state).is_protected
    }

    /// Returns the time at which the protection returns.
    pub fn allowed_until(&self) -> Option<Timestamp> {
        lock(&self.state).allowed_until
    }

    /// Rejects all requests for the objects of a type.
    pub fn forbid(&self, kind: &'static str) {
        lock(&self.state).forbidden.push(kind);
    }

    /// Removes the permission to change the objects of a type in one namespace.
    pub fn forbid_in(&self, namespace: &'static str, kind: &'static str) {
        lock(&self.state).forbidden_in.push((namespace, kind));
    }

    /// Ends the contact with the watches, such as during a problem of the network.
    pub fn interrupt(&self) {
        self.interrupt_with(Error::Unreachable {
            server: "https://192.168.4.10:6443".to_owned(),
            message: "the network is down".to_owned(),
        });
    }

    /// Ends the contact with the watches for a reason.
    pub fn interrupt_with(&self, reason: Error) {
        let mut state = lock(&self.state);
        state.interruption = Some(reason);
        state.report();
    }

    /// Returns to the contact with the watches.
    pub fn restore(&self) {
        let mut state = lock(&self.state);
        state.interruption = None;
        state.report();
    }

    /// Rejects the next change with this text of a call. An unconfirmed error does not
    /// reject the change, but hides the result. A partial error rejects only the later
    /// objects. The text of a drain has only the node. The text of a preview starts with
    /// "preview".
    pub fn fail(&self, call: &str, error: Error) {
        lock(&self.state).failures.insert(call.to_owned(), error);
    }

    /// Ends the sign-in at a time that the user must accept before a change by Helm.
    pub fn end_sign_in_at(&self, end: Timestamp) {
        lock(&self.state).sign_in_end = Some(end);
    }

    /// Selects the answer to the check of a deletion or of an eviction.
    pub fn answer_check(&self, name: &str, check: Check) {
        lock(&self.state).checks.insert(name.to_owned(), check);
    }

    /// Selects what the user must know about the next manifests.
    pub fn add_notice(&self, notice: Notice) {
        lock(&self.state).notices.push(notice);
    }

    /// Gives each pod files that a drain deletes.
    pub fn add_local_data(&self) {
        lock(&self.state).has_local_data = true;
    }

    /// Gives a revision of a Helm release a content that the app must not trust.
    pub fn damage_release(&self, name: &'static str, revision: u32) {
        lock(&self.state).damaged_releases.push((name, revision));
    }

    /// Replaces the damaged ones of some releases, as the core does.
    fn check_releases(&self, releases: Vec<Release>) -> Vec<Release> {
        let state = lock(&self.state);
        let is_damaged = |release: &Release| {
            let mut damaged = state.damaged_releases.iter();
            damaged.any(|(name, revision)| release.name == *name && release.revision == *revision)
        };
        let releases = releases.into_iter();
        releases
            .map(|release| {
                if is_damaged(&release) {
                    super::helm::damaged(&release)
                } else {
                    release
                }
            })
            .collect()
    }

    /// Adds or replaces an object, and tells it to all watches.
    pub fn put(&self, json: Value) {
        if let Ok(object) = Object::new(json) {
            lock(&self.state).replace(object.kind().to_owned(), object.key().clone(), Some(object));
        }
    }

    /// Removes an object.
    pub fn remove(&self, kind: &str, namespace: &str, name: &str) {
        let key = ObjectKey {
            namespace: Some(namespace.to_owned()).filter(|namespace| !namespace.is_empty()),
            name: name.to_owned(),
        };
        lock(&self.state).replace(kind.to_owned(), key, None);
    }

    /// Returns the name of the first pod of an application.
    pub fn pod_name(&self, app: &str) -> Option<String> {
        let state = lock(&self.state);
        let mut pods = state.objects.iter().filter(|object| object.kind() == "Pod");
        let pod = pods.find(|pod| pod.labels().get("app") == Some(&app));
        pod.map(|pod| pod.name().to_owned())
    }

    /// Returns the JSON of an object.
    pub fn json(&self, kind: &str, name: &str) -> Option<Value> {
        let state = lock(&self.state);
        let mut objects = state.objects.iter();
        objects
            .find(|object| object.kind() == kind && object.name() == name)
            .map(|object| object.json().clone())
    }

    /// Returns whether the app ended each question about the effect of a change.
    pub fn has_ended_questions(&self) -> bool {
        lock(&self.state).questions.iter().all(Control::is_canceled)
    }

    /// Remembers how the app can end a question.
    fn ask(&self, control: &Control) {
        lock(&self.state).questions.push(control.clone());
    }

    fn call(&self, text: impl Into<String>) {
        lock(&self.state).calls.push(text.into());
    }

    /// Fails before a change of a protected cluster, or after the user stopped it.
    fn check_change(&self, control: &Control) -> Result<(), Error> {
        let state = lock(&self.state);
        if state.is_protected {
            Err(Error::Protected(state.context.clone()))
        } else if control.is_canceled() {
            Err(Error::Canceled)
        } else {
            Ok(())
        }
    }

    /// Fails before a change by Helm if the user did not accept the end of the sign-in.
    fn check_sign_in(&self, accepted_end: Option<Timestamp>) -> Result<(), Error> {
        let end = lock(&self.state).sign_in_end;
        match end.filter(|end| accepted_end.is_none_or(|accepted| *end < accepted)) {
            Some(end) => Err(Error::SignInEnds(end)),
            None => Ok(()),
        }
    }

    /// Returns the effect of a change.
    fn review(&self, change: &Change) -> Result<ReviewedChange, Error> {
        let call = changes::describe(change);
        let failure = {
            let mut state = lock(&self.state);
            state.previews.push(call.clone());
            state.failures.remove(&format!("preview {call}"))
        };
        if let Some(error) = failure {
            return Err(error);
        }
        let effect = changes::apply(change, &|reference| self.find(reference))?;
        let reviewed = ReviewedChange::invented(change.clone(), effect);
        let object = match change {
            Change::Delete { object, .. } => object,
            Change::Apply { .. } => {
                let notices = lock(&self.state).notices.clone();
                return Ok(reviewed.with_invented_notices(notices));
            }
            _ => return Ok(reviewed),
        };
        let check = lock(&self.state).checks.get(object.name()).cloned();
        Ok(reviewed.with_invented_check(check.unwrap_or_default()))
    }

    fn find(&self, reference: &ObjectRef) -> Result<Object, Error> {
        let state = lock(&self.state);
        let mut objects = state.objects.iter();
        objects
            .find(|object| {
                object.kind() == reference.resource.kind && *object.key() == reference.key
            })
            .cloned()
            .ok_or_else(|| {
                let plural = &reference.resource.plural;
                Error::NotFound(format!("{plural} \"{}\" not found", reference.name()))
            })
    }
}

impl State {
    fn select(&self, resource: &ResourceType, query: &Query) -> Vec<Object> {
        let objects = self.objects.iter();
        objects
            .filter(|object| matches(object, resource, query))
            .cloned()
            .collect()
    }

    fn check(&self, resource: &ResourceType) -> Result<(), Error> {
        if let Some(error) = &self.interruption {
            return Err(error.clone());
        }
        if self.forbidden.contains(&resource.kind.as_str()) {
            let plural = &resource.plural;
            return Err(Error::Forbidden(format!(
                "User \"mina@example.com\" cannot list resource \"{plural}\""
            )));
        }
        Ok(())
    }

    /// Sends the objects and the state of the contact to all watches.
    fn report(&self) {
        for watcher in &self.watchers {
            match watcher {
                Watcher::Table(resource, query, sender) => {
                    let _ = sender.unbounded_send(self.first_rows(resource, query, None));
                }
                Watcher::Objects(resource, query, sender) => {
                    let _ = sender.unbounded_send(self.first_objects(resource, query));
                }
            }
        }
    }

    fn first_rows(
        &self,
        resource: &ResourceType,
        query: &Query,
        columns: Option<Vec<wheelhouse_core::Column>>,
    ) -> Update<Row> {
        let rows = self.check(resource).map(|()| {
            let objects = self.select(resource, query);
            objects.iter().map(tables::row).collect()
        });
        first(columns, rows)
    }

    fn first_objects(&self, resource: &ResourceType, query: &Query) -> Update<Object> {
        let objects = self.check(resource).map(|()| self.select(resource, query));
        first(None, objects)
    }

    fn replace(&mut self, kind: String, key: ObjectKey, object: Option<Object>) {
        self.objects
            .retain(|other| other.kind() != kind || *other.key() != key);
        self.objects.extend(object.clone());
        if self.interruption.is_some() {
            return;
        }
        self.watchers.retain(|watcher| {
            let (is_match, is_open) = match watcher {
                Watcher::Table(resource, query, sender) => {
                    (covers(resource, query, &kind, &key), !sender.is_closed())
                }
                Watcher::Objects(resource, query, sender) => {
                    (covers(resource, query, &kind, &key), !sender.is_closed())
                }
            };
            if is_match && is_open {
                match watcher {
                    Watcher::Table(_, _, sender) => {
                        let rows = object.iter().map(tables::row).collect();
                        let _ = sender.unbounded_send(update(None, rows, &key));
                    }
                    Watcher::Objects(_, _, sender) => {
                        let objects = object.iter().cloned().collect();
                        let _ = sender.unbounded_send(update(None, objects, &key));
                    }
                }
            }
            is_open
        });
    }
}

fn update<T>(
    columns: Option<Vec<wheelhouse_core::Column>>,
    changed: Vec<T>,
    key: &ObjectKey,
) -> Update<T> {
    let removed = if changed.is_empty() {
        vec![key.clone()]
    } else {
        Vec::new()
    };
    Update {
        columns: columns.map(Into::into),
        changed: changed.into_iter().map(Arc::new).collect(),
        removed,
        state: WatchState::Live,
    }
}

fn first<T>(
    columns: Option<Vec<wheelhouse_core::Column>>,
    items: Result<Vec<T>, Error>,
) -> Update<T> {
    let (items, state) = match items {
        Ok(items) => (items, WatchState::Live),
        Err(error) => (Vec::new(), WatchState::Interrupted(error)),
    };
    Update {
        columns: columns.map(Into::into),
        changed: items.into_iter().map(Arc::new).collect(),
        removed: Vec::new(),
        state,
    }
}

fn covers(resource: &ResourceType, query: &Query, kind: &str, key: &ObjectKey) -> bool {
    let is_place = match (&query.namespaces, &key.namespace) {
        (Namespaces::Some(names), Some(namespace)) => names.contains(namespace),
        (Namespaces::All, _) | (_, None) => true,
    };
    let is_name = query
        .fields
        .as_deref()
        .and_then(|fields| fields.strip_prefix("metadata.name="))
        .is_none_or(|name| name == key.name);
    resource.kind == kind && is_place && is_name
}

fn matches(object: &Object, resource: &ResourceType, query: &Query) -> bool {
    let labels = object.labels();
    covers(resource, query, object.kind(), object.key())
        && query
            .labels
            .iter()
            .flat_map(|labels| labels.split(','))
            .all(|label| {
                label
                    .split_once('=')
                    .is_some_and(|(name, value)| labels.get(name) == Some(&value))
            })
}

/// Returns the types of the invented clusters.
pub fn resources() -> Vec<Resource> {
    use Section::{Access, Cluster, Config, Custom, Network, Storage, Workloads};
    const RBAC: &str = "rbac.authorization.k8s.io";
    let types = [
        (Workloads, "batch", "v1", "CronJob", "cronjobs", true),
        (Workloads, "apps", "v1", "DaemonSet", "daemonsets", true),
        (Workloads, "apps", "v1", "Deployment", "deployments", true),
        (Workloads, "batch", "v1", "Job", "jobs", true),
        (Workloads, "", "v1", "Pod", "pods", true),
        (Workloads, "apps", "v1", "ReplicaSet", "replicasets", true),
        (Workloads, "apps", "v1", "StatefulSet", "statefulsets", true),
        (
            Network,
            "networking.k8s.io",
            "v1",
            "Ingress",
            "ingresses",
            true,
        ),
        (
            Network,
            "networking.k8s.io",
            "v1",
            "NetworkPolicy",
            "networkpolicies",
            true,
        ),
        (Network, "", "v1", "Service", "services", true),
        (Config, "", "v1", "ConfigMap", "configmaps", true),
        (
            Config,
            "autoscaling",
            "v2",
            "HorizontalPodAutoscaler",
            "horizontalpodautoscalers",
            true,
        ),
        (
            Config,
            "policy",
            "v1",
            "PodDisruptionBudget",
            "poddisruptionbudgets",
            true,
        ),
        (Config, "", "v1", "Secret", "secrets", true),
        (
            Storage,
            "",
            "v1",
            "PersistentVolumeClaim",
            "persistentvolumeclaims",
            true,
        ),
        (
            Storage,
            "storage.k8s.io",
            "v1",
            "StorageClass",
            "storageclasses",
            false,
        ),
        (Access, RBAC, "v1", "Role", "roles", true),
        (Access, "", "v1", "ServiceAccount", "serviceaccounts", true),
        (Cluster, "", "v1", "Event", "events", true),
        (Cluster, "", "v1", "Namespace", "namespaces", false),
        (Cluster, "", "v1", "Node", "nodes", false),
        (
            Custom,
            "cert-manager.io",
            "v1",
            "Certificate",
            "certificates",
            true,
        ),
        (Custom, "cert-manager.io", "v1", "Issuer", "issuers", true),
        (
            Custom,
            "monitoring.example.com",
            "v1",
            "Dashboard",
            "dashboards",
            true,
        ),
    ];
    types
        .into_iter()
        .map(
            |(section, group, version, kind, plural, is_namespaced)| Resource {
                resource: ResourceType {
                    group: group.to_owned(),
                    version: version.to_owned(),
                    kind: kind.to_owned(),
                    plural: plural.to_owned(),
                    is_namespaced,
                },
                section,
                short_names: Vec::new(),
                categories: Vec::new(),
                verbs: [
                    "get", "list", "watch", "create", "patch", "update", "delete",
                ]
                .map(str::to_owned)
                .to_vec(),
                subresources: match kind {
                    "Deployment" | "StatefulSet" | "ReplicaSet" => vec!["scale".to_owned()],
                    "Pod" => vec!["log".to_owned(), "exec".to_owned()],
                    _ => Vec::new(),
                },
            },
        )
        .collect()
}

/// The output of the first commands in an invented container.
const SESSION: &str = "/app $ ls -l /etc/settings\r\n\
    -rw-r--r--    1 root     root           212 Dec 30 09:12 \u{1b}[32mfeatures.yaml\u{1b}[0m\r\n\
    -rw-r--r--    1 root     root            64 Dec 30 09:12 \u{1b}[32mregion\u{1b}[0m\r\n\
    /app $ wget -qO- http://catalog:8080/healthz\r\n\
    {\"status\":\"ok\"}\r\n\
    /app $ ";

/// The key Control-D, which ends a shell.
const END_OF_INPUT: u8 = 4;

/// A program that prints a prompt and its input.
struct Echo(UnboundedSender<ShellEvent>);

impl Keyboard for Echo {
    fn write(&self, bytes: Vec<u8>) {
        let event = if bytes == [END_OF_INPUT] {
            ShellEvent::Ended(Ok(0))
        } else {
            ShellEvent::Output(bytes)
        };
        let _ = self.0.unbounded_send(event);
    }

    fn resize(&self, _: WindowSize) {}
}

fn open_shell() -> OpenShell {
    let (sender, receiver) = unbounded();
    let _ = sender.unbounded_send(ShellEvent::Output(SESSION.as_bytes().to_vec()));
    (Box::new(Echo(sender)), receiver.boxed())
}

impl Api for InventedCluster {
    fn set_protected(&self, is_protected: bool) {
        let mut state = lock(&self.state);
        state.is_protected = is_protected;
        state.allowed_until = None;
    }

    fn allow_changes_until(&self, end: Timestamp) {
        let mut state = lock(&self.state);
        state.is_protected = false;
        state.allowed_until = Some(end);
    }

    fn reconnect(&self) {
        self.call("reconnect");
    }

    fn version(&self, _: &Control) -> Result<ClusterVersion, Error> {
        Ok(ClusterVersion {
            version: "v1.37.4".to_owned(),
            platform: "linux/arm64".to_owned(),
        })
    }

    fn resources(&self, _: &Control) -> Result<Vec<Resource>, Error> {
        Ok(resources())
    }

    fn watch_table(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Row>> {
        let mut state = lock(&self.state);
        let (sender, receiver) = unbounded();
        let columns = Some(tables::columns(&resource.kind));
        let _ = sender.unbounded_send(state.first_rows(resource, query, columns));
        state
            .watchers
            .push(Watcher::Table(resource.clone(), query.clone(), sender));
        receiver.boxed()
    }

    fn watch_objects(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Object>> {
        let mut state = lock(&self.state);
        let (sender, receiver) = unbounded();
        let _ = sender.unbounded_send(state.first_objects(resource, query));
        state
            .watchers
            .push(Watcher::Objects(resource.clone(), query.clone(), sender));
        receiver.boxed()
    }

    fn objects(
        &self,
        resource: &ResourceType,
        query: &Query,
        _: &Control,
    ) -> Result<Vec<Object>, Error> {
        let state = lock(&self.state);
        state.check(resource)?;
        Ok(state.select(resource, query))
    }

    fn object(&self, reference: &ObjectRef, _: &Control) -> Result<Object, Error> {
        self.find(reference)
    }

    fn logs(&self, object: &ObjectRef, query: &LogQuery) -> Stream<LogUpdate> {
        let state = lock(&self.state);
        let pods: Vec<&Object> = state
            .objects
            .iter()
            .filter(|pod| pod.kind() == "Pod" && pod.namespace() == object.namespace())
            .filter(|pod| {
                pod.name() == object.name() || pod.labels().get("app") == Some(&object.name())
            })
            .collect();
        let lines = logs::lines(&pods, query);
        let end = stream::iter([LogUpdate::Lines(lines)]);
        if query.is_following {
            end.chain(stream::pending()).boxed()
        } else {
            end.boxed()
        }
    }

    fn shell(
        &self,
        pod: &ObjectRef,
        options: &ShellOptions,
        control: &Control,
    ) -> Result<OpenShell, Error> {
        self.check_change(control)?;
        self.call(format!(
            "shell {} {}",
            pod.name(),
            options.command.join(" ")
        ));
        Ok(open_shell())
    }

    fn debug_shell(
        &self,
        pod: &ObjectRef,
        options: &DebugOptions,
        control: &Control,
    ) -> Result<OpenShell, Error> {
        self.check_change(control)?;
        self.call(format!("debug {} {}", pod.name(), options.image));
        Ok(open_shell())
    }

    fn forward(
        &self,
        object: &ObjectRef,
        port: u16,
        local_port: Option<u16>,
        _: &Control,
    ) -> Result<(SocketAddr, Stream<ForwardStatus>), Error> {
        let used = self.calls().len() as u16;
        let local = local_port.unwrap_or(50_080 + used);
        self.call(format!("forward {} {local}:{port}", object.label()));
        let status = ForwardStatus {
            pod: Some(format!("{}-0", object.name())),
            connections: 2,
            sent: 18_432,
            received: 1_604_321,
            problem: None,
        };
        let statuses = stream::iter([status]).chain(stream::pending());
        Ok(((Ipv4Addr::LOCALHOST, local).into(), statuses.boxed()))
    }

    fn events(&self, object: &Object, _: &Control) -> Result<Vec<Event>, Error> {
        let state = lock(&self.state);
        let events = state.objects.iter().filter(|event| {
            event.kind() == "Event" && event.json()["involvedObject"]["uid"] == object.uid()
        });
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Ok(events
            .map(|event| {
                let json = event.json();
                Event {
                    is_warning: json["type"] == "Warning",
                    reason: text(&json["reason"]),
                    message: text(&json["message"]),
                    source: text(&json["source"]["component"]),
                    count: json["count"].as_u64().unwrap_or(1),
                    first_at: text(&json["firstTimestamp"]).parse().ok(),
                    last_at: text(&json["lastTimestamp"]).parse().ok(),
                }
            })
            .collect())
    }

    fn preview(
        &self,
        changes: &[Change],
        control: &Control,
    ) -> Result<Vec<Result<ReviewedChange, Error>>, Error> {
        self.ask(control);
        Ok(changes.iter().map(|change| self.review(change)).collect())
    }

    fn perform(&self, reviewed: &ReviewedChange, control: &Control) -> Result<Vec<Changed>, Error> {
        self.check_change(control)?;
        let change = reviewed.change();
        let call = changes::describe(change);
        self.call(call.clone());
        let failure = lock(&self.state).failures.remove(&call);
        let count = match &failure {
            // The cluster performs a change whose answer gets lost.
            None | Some(Error::Unconfirmed(_)) => usize::MAX,
            Some(Error::Partial { done, .. }) => *done,
            Some(error) => return Err(error.clone()),
        };
        let changed = changes::apply(change, &|reference| self.find(reference))?;
        changes::check_reviewed(reviewed, &changed)?;
        let mut state = lock(&self.state);
        for change in changed.iter().take(count) {
            let kind = change.object.resource.kind.clone();
            state.replace(kind, change.object.key.clone(), change.after.clone());
        }
        failure.map_or(Ok(changed), Err)
    }

    fn revisions(&self, object: &ObjectRef, _: &Control) -> Result<Vec<Revision>, Error> {
        let current = self.find(object)?;
        let template = current.json()["spec"]["template"].clone();
        let image = template["spec"]["containers"][0]["image"].clone();
        let image = image.as_str().unwrap_or_default();
        let name = image.rsplit_once(':').map_or(image, |(name, _)| name);
        let revision = |number: u64, tag: &str, days: i64| {
            let image = format!("{name}:{tag}");
            let mut template = template.clone();
            template["spec"]["containers"][0]["image"] = image.clone().into();
            template["metadata"]["name"] = object.name().into();
            template["apiVersion"] = "v1".into();
            template["kind"] = "PodTemplate".into();
            Ok::<_, Error>(Revision::invented(
                number,
                Timestamp::now() - SignedDuration::from_hours(24 * days),
                vec![image],
                number == 3,
                Object::new(template)?,
            ))
        };
        let tag = image.rsplit_once(':').map_or("latest", |(_, tag)| tag);
        Ok(vec![
            revision(3, tag, 0)?,
            revision(2, "2.7.4", 9)?,
            revision(1, "2.7.1", 30)?,
        ])
    }

    fn pods_to_drain(&self, node: &str, _: &Control) -> Result<DrainPlan, Error> {
        let state = lock(&self.state);
        let pods = state.objects.iter().filter(|pod| {
            pod.kind() == "Pod"
                && pod.json()["spec"]["nodeName"] == node
                && pod.json()["status"]["phase"] == "Running"
        });
        let pods = pods.map(|pod| {
            let pod = ObjectRef::new(ResourceType::pods(), pod.namespace(), pod.name());
            DrainPod::invented(pod, state.has_local_data, false)
        });
        Ok(DrainPlan::invented(node, pods.collect()))
    }

    fn check_evictions(&self, plan: &DrainPlan, control: &Control) -> Result<Vec<Check>, Error> {
        self.ask(control);
        let state = lock(&self.state);
        let answer = |pod: &DrainPod| state.checks.get(pod.pod.name()).cloned();
        let pods = plan.pods.iter();
        Ok(pods.map(|pod| answer(pod).unwrap_or_default()).collect())
    }

    fn drain(
        &self,
        plan: &DrainPlan,
        _: &DrainOptions,
        control: &Control,
        report: &mut dyn FnMut(DrainProgress),
    ) -> Result<(), Error> {
        self.check_change(control)?;
        let count = plan.pods.len();
        self.call(format!("drain {} with {count} pods", plan.node()));
        let failure = {
            let mut state = lock(&self.state);
            state.failures.remove(&format!("drain {}", plan.node()))
        };
        // A drain closes the node before it stops the first pod.
        if matches!(failure, None | Some(Error::DrainStopped { .. })) {
            let node = ObjectRef::new(ResourceType::nodes(), None, plan.node());
            let mut json = self.find(&node)?.json().clone();
            json["spec"]["unschedulable"] = true.into();
            self.put(json);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        report(DrainProgress {
            total: plan.pods.len(),
            remaining: Vec::new(),
        });
        Ok(())
    }

    fn permissions(&self, namespace: &str, _: &Control) -> Result<Permissions, Error> {
        let everything = || vec!["*".to_owned()];
        let state = lock(&self.state);
        let local = state.forbidden_in.iter();
        let local = local.filter(|(place, _)| *place == namespace);
        let forbidden: Vec<&str> = local
            .map(|(_, kind)| *kind)
            .chain(state.forbidden.iter().copied())
            .collect();
        let resources = if forbidden.is_empty() {
            everything()
        } else {
            let allowed = resources().into_iter();
            allowed
                .filter(|resource| !forbidden.contains(&resource.resource.kind.as_str()))
                .map(|resource| resource.resource.plural)
                .collect()
        };
        Ok(Permissions {
            rules: vec![PermissionRule {
                verbs: everything(),
                groups: everything(),
                resources,
                names: Vec::new(),
            }],
            is_complete: true,
        })
    }

    fn is_allowed(&self, _: Option<&str>, action: &Action, _: &Control) -> Result<bool, Error> {
        let state = lock(&self.state);
        Ok(!state.forbidden.contains(&action.resource.kind.as_str()))
    }

    fn measure_nodes(&self, _: &Control) -> Result<Vec<Measurement>, Error> {
        let number = {
            let mut state = lock(&self.state);
            state.check(&ResourceType::cluster_wide(
                "",
                "v1",
                "NodeMetrics",
                "nodes",
            ))?;
            next_number(&mut state.measurements.1)
        };
        let used = [
            ("node-a", 1_250, 7_200),
            ("node-b", 2_900, 9_800),
            ("node-c", 640, 5_100),
        ];
        Ok(used
            .into_iter()
            .map(|(name, cpu, memory)| measurement(None, name, "", (cpu, memory), number))
            .collect())
    }

    fn measure_pods(&self, query: &Query, _: &Control) -> Result<Vec<Measurement>, Error> {
        let mut state = lock(&self.state);
        if state.forbidden.contains(&"PodMetrics") {
            return Err(Error::NoMetrics);
        }
        let number = next_number(&mut state.measurements.0);
        let pods = state.select(&ResourceType::pods(), query).into_iter();
        Ok(pods
            .filter(|pod| pod.json()["status"]["containerStatuses"][0]["ready"] == true)
            .map(|pod| {
                // The name decides the usage, so each picture shows the same values.
                let sum: u64 = pod.name().bytes().map(u64::from).sum();
                let container = pod.json()["spec"]["containers"][0]["name"].clone();
                let container = container.as_str().unwrap_or_default();
                let (cpu, memory) = (sum * 37 % 180 + 8, sum * 53 % 150 + 60);
                measurement(
                    pod.namespace(),
                    pod.name(),
                    container,
                    (cpu, memory),
                    number,
                )
            })
            .collect())
    }

    fn releases(&self, namespaces: &Namespaces, _: &Control) -> Result<Releases, Error> {
        let check = |kind, plural| {
            lock(&self.state).check(&ResourceType::namespaced("", "v1", kind, plural))
        };
        let copied = lock(&self.state).copied_releases.clone();
        let releases = super::helm::releases(namespaces).into_iter();
        let releases = releases.flat_map(|release| {
            let copy = copied.contains(&&*release.name).then(|| Release {
                store: ReleaseStore::ConfigMaps,
                ..release.clone()
            });
            [release].into_iter().chain(copy)
        });
        let mut releases = self.check_releases(releases.collect());
        let hidden = match (check("Secret", "secrets"), check("ConfigMap", "configmaps")) {
            (Ok(()), Ok(())) => None,
            (Err(error), Ok(())) => Some((ReleaseStore::Secrets, error)),
            (Ok(()), Err(error)) => Some((ReleaseStore::ConfigMaps, error)),
            (Err(error), Err(_)) => return Err(error),
        };
        if let Some((store, _)) = &hidden {
            releases.retain(|release| release.store != *store);
        }
        Ok(Releases { releases, hidden })
    }

    fn release_history(&self, release: &Release, _: &Control) -> Result<Vec<Release>, Error> {
        Ok(self.check_releases(super::helm::history(release)))
    }

    fn release_content(&self, release: &Release, _: &Control) -> Result<ReleaseContent, Error> {
        if let Some(problem) = &release.problem {
            return Err(Error::NotPossible(problem.clone()));
        }
        Ok(super::helm::content(release))
    }

    fn has_helm(&self) -> bool {
        true
    }

    fn roll_back_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.check_change(control)?;
        self.check_sign_in(accepted_end)?;
        let call = format!("helm rollback {} {}", release.name, release.revision);
        self.call(call.clone());
        let failure = lock(&self.state).failures.remove(&call);
        failure.map_or(Ok(()), Err)
    }

    fn uninstall_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.check_change(control)?;
        self.check_sign_in(accepted_end)?;
        let call = format!("helm uninstall {}", release.name);
        self.call(call.clone());
        let failure = lock(&self.state).failures.remove(&call);
        failure.map_or(Ok(()), Err)
    }

    fn preview_upgrade(
        &self,
        upgrade: &ReleaseUpgrade,
        control: &Control,
    ) -> Result<ReviewedUpgrade, Error> {
        self.check_change(control)?;
        let call = format!("preview helm upgrade {}", upgrade.release.name);
        let failure = lock(&self.state).failures.remove(&call);
        failure.map_or_else(|| Ok(super::helm::review(upgrade)), Err)
    }

    fn upgrade_release(
        &self,
        reviewed: &ReviewedUpgrade,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.check_change(control)?;
        self.check_sign_in(accepted_end)?;
        let after = &reviewed.after.release;
        let call = format!("helm upgrade {} {}", after.name, after.chart_version);
        self.call(call.clone());
        lock(&self.state).upgrades.push(reviewed.upgrade.clone());
        let failure = lock(&self.state).failures.remove(&call);
        failure.map_or(Ok(()), Err)
    }
}

/// Counts a measurement, and returns its number from 0.
fn next_number(count: &mut usize) -> usize {
    *count += 1;
    *count - 1
}

/// Creates a measurement with its processor time in thousandths and its memory in MiB. The
/// number decides the time and the deviation from these amounts.
fn measurement(
    namespace: Option<&str>,
    name: &str,
    container: &str,
    (cpu, memory): (u64, u64),
    number: usize,
) -> Measurement {
    /// The deviations in percent. The first one shows the original amounts.
    const CPU: [u64; 8] = [100, 92, 108, 131, 117, 96, 84, 103];
    const MEMORY: [u64; 6] = [100, 101, 103, 104, 97, 98];
    let amounts = Amounts {
        cpu_millis: Some(cpu * CPU[number % CPU.len()] / 100),
        memory_bytes: Some((memory << 20) * MEMORY[number % MEMORY.len()] / 100),
    };
    // The clock of a test does not move, so the number replaces it.
    let time = SignedDuration::from_secs(30 * number as i64);
    Measurement {
        key: ObjectKey {
            namespace: namespace.map(str::to_owned),
            name: name.to_owned(),
        },
        measured_at: Some(Timestamp::now() + time),
        total: amounts,
        containers: [(container.to_owned(), amounts)]
            .into_iter()
            .filter(|(name, _)| !name.is_empty())
            .collect(),
    }
}
