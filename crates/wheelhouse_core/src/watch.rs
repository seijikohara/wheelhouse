//! Lists the objects of a type, and follows their changes.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use tokio::time::{sleep, timeout};

use crate::{
    Error,
    collection::{Keyed, Update, WatchState},
    connection::Connection,
    lines::Lines,
    object::Object,
    request::Call,
    resource::{ObjectKey, ObjectRef, ResourceType},
    table::{ACCEPT_TABLE, Column, ListMetadata, RawTable, Row},
    updates::{Pending, Receiver, Sender, channel},
};

/// The number of objects in one answer. `kubectl` uses the same number.
const PAGE_SIZE: &str = "500";
/// The time after which the API server ends a watch, in seconds. The next watch
/// continues at the same place.
const WATCH_SECONDS: u64 = 290;
/// The additional time until the crate ends a watch that the server did not end.
const WATCH_MARGIN: Duration = Duration::from_secs(30);
/// The shortest time between two watches. It prevents a busy loop if the server
/// ends every watch at once.
const SHORTEST_WATCH: Duration = Duration::from_secs(1);
/// The pause after the first failure. Each failure doubles it.
const FIRST_PAUSE: Duration = Duration::from_millis(500);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// The time between two lists of a type without a watch, such as the measured
/// values of metrics-server. The server measures every 15 seconds.
const POLL_INTERVAL: Duration = Duration::from_secs(15);

/// The namespaces that a query covers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Namespaces {
    /// All namespaces. The user needs a permission for the whole cluster.
    #[default]
    All,
    /// The given namespaces.
    Some(Vec<String>),
}

/// Selects objects of a type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// The namespaces. Types without namespaces ignore the value.
    pub namespaces: Namespaces,
    /// A label selector in the syntax of `kubectl`, such as `app=web,tier!=db`.
    pub labels: Option<String>,
    /// A field selector in the syntax of `kubectl`, such as `spec.nodeName=a`.
    pub fields: Option<String>,
}

impl Query {
    /// Selects the objects of one namespace.
    pub fn namespace(namespace: impl Into<String>) -> Self {
        Self {
            namespaces: Namespaces::Some(vec![namespace.into()]),
            ..Self::default()
        }
    }

    /// Selects one object.
    pub fn object(object: &ObjectRef) -> Self {
        Self {
            namespaces: object.namespace().map_or(Namespaces::All, |namespace| {
                Namespaces::Some(vec![namespace.to_owned()])
            }),
            labels: None,
            fields: Some(format!("metadata.name={}", object.name())),
        }
    }

    /// Adds a label selector.
    #[must_use]
    pub fn with_labels(self, labels: impl Into<String>) -> Self {
        Self {
            labels: Some(labels.into()).filter(|labels| !labels.is_empty()),
            ..self
        }
    }

    /// Adds a field selector.
    #[must_use]
    pub fn with_fields(self, fields: impl Into<String>) -> Self {
        Self {
            fields: Some(fields.into()).filter(|fields| !fields.is_empty()),
            ..self
        }
    }

    /// Returns one request for each part of the cluster.
    fn calls(&self, resource: &ResourceType) -> Vec<Call> {
        let paths = match &self.namespaces {
            Namespaces::Some(namespaces) if resource.is_namespaced => namespaces
                .iter()
                .map(|namespace| resource.path(Some(namespace)))
                .collect(),
            _ => vec![resource.path(None)],
        };
        paths
            .into_iter()
            .map(|path| {
                Call::get(path)
                    .query_if("labelSelector", self.labels.as_deref())
                    .query_if("fieldSelector", self.fields.as_deref())
            })
            .collect()
    }
}

/// A form of the answers of the API server.
pub(crate) trait Format: Send + Sync + 'static {
    type Item: Keyed + PartialEq + Send + Sync + 'static;

    fn accept(&self) -> &'static str;

    /// Reads an answer with many objects.
    fn read_page(&self, content: &[u8]) -> Option<Page<Self::Item>>;

    /// Reads the object of an event.
    fn read_item(&self, content: &str) -> Option<(String, Option<Self::Item>)>;

    /// Returns the version of an object. The text is empty if it has none.
    fn version(item: &Self::Item) -> &str;
}

/// A part of a list.
pub(crate) struct Page<T> {
    metadata: ListMetadata,
    columns: Option<Vec<Column>>,
    items: Vec<T>,
}

/// Reads tables.
pub(crate) struct Tables;

impl Format for Tables {
    type Item = Row;

    fn accept(&self) -> &'static str {
        ACCEPT_TABLE
    }

    fn read_page(&self, content: &[u8]) -> Option<Page<Row>> {
        let mut table: RawTable = serde_json::from_slice(content).ok()?;
        Some(Page {
            metadata: std::mem::take(&mut table.metadata),
            columns: table.columns(),
            items: table.rows().collect(),
        })
    }

    fn read_item(&self, content: &str) -> Option<(String, Option<Row>)> {
        let mut table: RawTable = serde_json::from_str(content).ok()?;
        let version = std::mem::take(&mut table.metadata.resource_version);
        Some((version, table.rows().next()))
    }

    fn version(item: &Row) -> &str {
        &item.version
    }
}

/// Reads objects.
pub(crate) struct Objects {
    api_version: String,
    kind: String,
    /// Whether the objects contain only their metadata.
    is_partial: bool,
}

impl Objects {
    pub fn of(resource: &ResourceType) -> Self {
        Self {
            api_version: resource.api_version(),
            kind: resource.kind.clone(),
            is_partial: false,
        }
    }

    /// Reads only the metadata of the objects. Use the format only for lists.
    pub fn metadata_of(resource: &ResourceType) -> Self {
        Self {
            is_partial: true,
            ..Self::of(resource)
        }
    }
}

#[derive(Deserialize)]
struct RawList {
    #[serde(default)]
    metadata: ListMetadata,
    items: Option<Vec<Value>>,
}

impl Format for Objects {
    type Item = Object;

    fn accept(&self) -> &'static str {
        if self.is_partial {
            "application/json;as=PartialObjectMetadataList;v=v1;g=meta.k8s.io,application/json"
        } else {
            "application/json"
        }
    }

    fn read_page(&self, content: &[u8]) -> Option<Page<Object>> {
        let list: RawList = serde_json::from_slice(content).ok()?;
        let items = list.items.into_iter().flatten().map(|mut item| {
            // The objects in a list of a built-in type have no type of their own.
            if self.is_partial || item["kind"].is_null() {
                item["apiVersion"] = self.api_version.as_str().into();
                item["kind"] = self.kind.as_str().into();
            }
            Object::new(item).ok()
        });
        Some(Page {
            metadata: list.metadata,
            columns: None,
            items: items.collect::<Option<_>>()?,
        })
    }

    fn read_item(&self, content: &str) -> Option<(String, Option<Object>)> {
        let object = Object::new(serde_json::from_str(content).ok()?).ok()?;
        Some((object.resource_version().to_owned(), Some(object)))
    }

    fn version(item: &Object) -> &str {
        item.resource_version()
    }
}

/// Reads all objects of a query once.
pub(crate) async fn list<F: Format>(
    connection: &Connection,
    format: &F,
    resource: &ResourceType,
    query: &Query,
) -> Result<Vec<F::Item>, Error> {
    let mut items = Vec::new();
    for call in query.calls(resource) {
        let mut next = String::new();
        loop {
            let page = read_page(connection, format, &call, &next).await?;
            items.extend(page.items);
            next = page.metadata.next;
            if next.is_empty() {
                break;
            }
        }
    }
    Ok(items)
}

async fn read_page<F: Format>(
    connection: &Connection,
    format: &F,
    call: &Call,
    next: &str,
) -> Result<Page<F::Item>, Error> {
    let call = call
        .clone()
        .accept(format.accept())
        .query("limit", PAGE_SIZE)
        .query_if("continue", Some(next).filter(|next| !next.is_empty()));
    let content = connection.bytes(&call).await?;
    format
        .read_page(&content)
        .ok_or_else(|| Error::UnknownResponse(call.path().to_owned()))
}

/// The changes that wait for the app.
pub(crate) struct Changes<T> {
    columns: Option<Arc<[Column]>>,
    /// `None` means that the object no longer exists.
    items: HashMap<ObjectKey, Option<Arc<T>>>,
    /// The state of each part of the query.
    states: Vec<WatchState>,
    is_new_state: bool,
}

impl<T> Changes<T> {
    /// Returns the state of the whole query.
    fn state(&self) -> WatchState {
        let interrupted = |state: &&WatchState| matches!(state, WatchState::Interrupted(_));
        let states = || self.states.iter();
        states()
            .find(interrupted)
            .or_else(|| states().find(|state| **state == WatchState::Loading))
            .cloned()
            .unwrap_or(WatchState::Live)
    }

    fn set_state(&mut self, part: usize, state: WatchState) {
        if self.states[part] != state {
            self.states[part] = state;
            self.is_new_state = true;
        }
    }
}

impl<T: Send + Sync + 'static> Pending for Changes<T> {
    type Update = Update<T>;

    fn take(&mut self) -> Option<Update<T>> {
        if self.items.is_empty() && self.columns.is_none() && !self.is_new_state {
            return None;
        }
        self.is_new_state = false;
        let mut update = Update {
            columns: self.columns.take(),
            changed: Vec::with_capacity(self.items.len()),
            removed: Vec::new(),
            state: self.state(),
        };
        for (key, item) in self.items.drain() {
            match item {
                Some(item) => update.changed.push(item),
                None => update.removed.push(key),
            }
        }
        Some(update)
    }
}

/// Prepares a watch. The caller must run the returned task.
pub(crate) fn watch<F: Format>(
    connection: Arc<Connection>,
    format: F,
    resource: &ResourceType,
    query: &Query,
) -> (
    impl Future<Output = ()> + Send + 'static,
    Receiver<Changes<F::Item>>,
) {
    let calls = query.calls(resource);
    let (sender, receiver) = channel(Changes {
        columns: None,
        items: HashMap::new(),
        states: vec![WatchState::Loading; calls.len()],
        is_new_state: false,
    });
    let task = async move {
        // An empty selection of namespaces is complete at once. All other queries
        // send no empty update, because the first objects had to wait after it.
        if calls.is_empty() {
            sender.update(|changes| changes.is_new_state = true);
        }
        let parts = calls.into_iter().enumerate().map(|(part, call)| {
            let watcher = Watcher {
                connection: &connection,
                format: &format,
                sender: &sender,
                call,
                part,
                columns: Arc::new([]),
                known: HashMap::new(),
                version: None,
            };
            watcher.run()
        });
        tokio::join!(sender.pace(), join_all(parts));
    };
    (task, receiver)
}

/// Follows one part of a query.
struct Watcher<'a, F: Format> {
    connection: &'a Connection,
    format: &'a F,
    sender: &'a Sender<Changes<F::Item>>,
    call: Call,
    part: usize,
    /// The columns that the app knows.
    columns: Arc<[Column]>,
    /// The objects that the app knows.
    known: HashMap<ObjectKey, Arc<F::Item>>,
    /// The place in the history of the cluster. `None` requires a new list.
    version: Option<String>,
}

/// An event of a watch. The API server sends one line for each event.
#[derive(Deserialize)]
struct Event<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    object: &'a RawValue,
}

impl<F: Format> Watcher<'_, F> {
    async fn run(mut self) {
        let connection = self.connection;
        let mut renewals = connection.renewals();
        let mut pause = FIRST_PAUSE;
        loop {
            let result = tokio::select! {
                biased;
                // The next round uses a new connection.
                _ = renewals.changed() => Ok(()),
                result = self.follow() => result,
            };
            match result {
                Ok(()) => pause = FIRST_PAUSE,
                // The API server forgot the place in the history.
                Err(error) if error.is_expired() => {
                    self.version = None;
                    sleep(pause).await;
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
                Err(error) => {
                    // The debug form hides the messages of the authentication program.
                    log::warn!("The watch of {} waits: {error:?}", self.call.path());
                    self.report(WatchState::Interrupted(error));
                    tokio::select! {
                        _ = renewals.changed() => {}
                        () = sleep(pause) => {}
                    }
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
            }
        }
    }

    /// Follows the changes until the watch ends. An interrupted watch is not an
    /// error, because the next one continues at the same place.
    async fn follow(&mut self) -> Result<(), Error> {
        let version = match &self.version {
            Some(version) => version.clone(),
            None => self.list().await?,
        };
        let start = Instant::now();
        let call = self
            .call
            .clone()
            .accept(self.format.accept())
            .query("watch", "true")
            .query("allowWatchBookmarks", "true")
            .query("resourceVersion", &version)
            .query("timeoutSeconds", WATCH_SECONDS.to_string());
        let body = match self.connection.stream(&call).await {
            Err(error) if error.is_unsupported() => return self.poll().await,
            result => result?,
        };
        self.report(WatchState::Live);
        let limit = Duration::from_secs(WATCH_SECONDS) + WATCH_MARGIN;
        // An elapsed time means that the connection is dead.
        let result = timeout(limit, self.read_events(Lines::new(body))).await;
        result.unwrap_or(Ok(()))?;
        sleep(SHORTEST_WATCH.saturating_sub(start.elapsed())).await;
        Ok(())
    }

    /// Lists the objects again after a pause.
    async fn poll(&mut self) -> Result<(), Error> {
        self.report(WatchState::Live);
        sleep(POLL_INTERVAL).await;
        self.version = None;
        Ok(())
    }

    /// Reads all objects, and returns the place in the history after them.
    async fn list(&mut self) -> Result<String, Error> {
        let mut missing: HashSet<ObjectKey> = self.known.keys().cloned().collect();
        let mut next = String::new();
        loop {
            let page = read_page(self.connection, self.format, &self.call, &next).await?;
            for item in &page.items {
                missing.remove(item.key());
            }
            if let Some(columns) = page.columns
                && *columns != *self.columns
            {
                self.columns = columns.into();
                let columns = self.columns.clone();
                self.sender
                    .update(|changes| changes.columns = Some(columns));
            }
            self.add(page.items);
            next = page.metadata.next;
            if next.is_empty() {
                self.remove(missing);
                self.version = Some(page.metadata.resource_version.clone());
                return Ok(page.metadata.resource_version);
            }
        }
    }

    async fn read_events(&mut self, mut lines: Lines) -> Result<(), Error> {
        // The last line can be incomplete. The next watch repeats its event.
        while let Ok(line) = lines.next().await {
            let unknown = || Error::UnknownResponse(self.call.path().to_owned());
            let event: Event = serde_json::from_slice(line).map_err(|_| unknown())?;
            let content = event.object.get();
            if event.kind == "ERROR" {
                let status: kube::core::Status =
                    serde_json::from_str(content).map_err(|_| unknown())?;
                return Err(Error::from_status(&status));
            }
            let (version, item) = self.format.read_item(content).ok_or_else(unknown)?;
            match (event.kind, item) {
                // A bookmark contains only the place in the history.
                ("BOOKMARK", _) | (_, None) => {}
                ("DELETED", Some(item)) => self.remove([item.key().clone()]),
                (_, Some(item)) => self.add(vec![item]),
            }
            self.version = Some(version);
        }
        Ok(())
    }

    /// Reports the objects that the app does not know in this form.
    fn add(&mut self, items: Vec<F::Item>) {
        let mut changed = Vec::new();
        for item in items {
            let is_known = self.known.get(item.key()).is_some_and(|known| {
                let version = F::version(&item);
                !version.is_empty() && version == F::version(known) || **known == item
            });
            if !is_known {
                let item = Arc::new(item);
                self.known.insert(item.key().clone(), item.clone());
                changed.push(item);
            }
        }
        if !changed.is_empty() {
            self.sender.update(|changes| {
                for item in changed {
                    changes.items.insert(item.key().clone(), Some(item));
                }
            });
        }
    }

    fn remove(&mut self, keys: impl IntoIterator<Item = ObjectKey>) {
        let removed: Vec<ObjectKey> = keys
            .into_iter()
            .filter(|key| self.known.remove(key).is_some())
            .collect();
        if !removed.is_empty() {
            self.sender.update(|changes| {
                changes
                    .items
                    .extend(removed.into_iter().map(|key| (key, None)));
            });
        }
    }

    fn report(&self, state: WatchState) {
        self.sender
            .update(|changes| changes.set_state(self.part, state));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::{
        Collection,
        testing::{Answer, FakeServer, eventually, next, read_until},
    };

    fn pod(name: &str, version: &str) -> Value {
        json!({"metadata": {"name": name, "namespace": "shop", "resourceVersion": version}})
    }

    fn list(version: &str, pods: &[Value]) -> Value {
        json!({"kind": "PodList", "metadata": {"resourceVersion": version}, "items": pods})
    }

    fn event(kind: &str, object: &Value) -> String {
        let mut object = object.clone();
        if object["kind"].is_null() {
            object["apiVersion"] = "v1".into();
            object["kind"] = "Pod".into();
        }
        format!("{}\n", json!({"type": kind, "object": object}))
    }

    fn names(collection: &Collection<Object>) -> Vec<&str> {
        collection.items().iter().map(|item| item.name()).collect()
    }

    /// Returns the versions at which the app started a watch.
    fn watched_versions(server: &FakeServer) -> Vec<String> {
        let requests = server.requests();
        let watches = requests.iter().filter(|request| request.is_watch());
        watches
            .filter_map(|request| {
                let mut parameters = request.query.split('&');
                parameters
                    .find_map(|parameter| parameter.strip_prefix("resourceVersion="))
                    .map(str::to_owned)
            })
            .collect()
    }

    fn list_count(server: &FakeServer) -> usize {
        let requests = server.requests();
        requests
            .iter()
            .filter(|request| !request.is_watch())
            .count()
    }

    #[test]
    fn an_interrupted_watch_continues_at_the_same_place() {
        let watches = AtomicUsize::new(0);
        let server = FakeServer::start(move |request, mut answer: Answer| {
            if !request.is_watch() {
                return answer.json(200, &list("10", &[pod("a", "9"), pod("b", "8")]));
            }
            match watches.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    answer.start();
                    answer.send(&event("ADDED", &pod("c", "11")));
                    answer.send(&event("BOOKMARK", &pod("", "15")));
                    // The connection breaks within an event.
                    answer.send("{\"type\": \"DELETED\", \"object\": {\"kind");
                }
                1 => {
                    answer.start();
                    answer.send(&event("DELETED", &pod("a", "16")));
                    answer.finish();
                }
                _ => {
                    answer.start();
                    answer.wait_for_close();
                }
            }
        });
        let cluster = server.connect();
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &Query::namespace("shop"));
        let mut pods = Collection::default();
        read_until(&mut updates, &mut pods, "the events", |pods| {
            assert!(!matches!(pods.state(), WatchState::Interrupted(_)));
            names(pods) == ["b", "c"]
        });
        eventually("three watches", || {
            (watched_versions(&server).len() == 3).then_some(())
        });
        assert_eq!(watched_versions(&server), ["10", "15", "16"]);
        assert_eq!(list_count(&server), 1);
    }

    #[test]
    fn an_expired_place_needs_a_new_list() {
        for is_event in [true, false] {
            let lists = AtomicUsize::new(0);
            let expired = json!({
                "kind": "Status", "code": 410, "reason": "Expired",
                "message": "too old resource version",
            });
            let server = FakeServer::start(move |request, mut answer: Answer| {
                if !request.is_watch() {
                    let pods = match lists.fetch_add(1, Ordering::SeqCst) {
                        0 => list("10", &[pod("a", "1"), pod("b", "2"), pod("c", "3")]),
                        _ => list("90", &[pod("b", "2"), pod("c", "80"), pod("d", "81")]),
                    };
                    answer.json(200, &pods);
                } else if request.query.contains("resourceVersion=90") {
                    answer.start();
                    answer.wait_for_close();
                } else if is_event {
                    answer.start();
                    answer.send(&event("ERROR", &expired));
                    answer.finish();
                } else {
                    answer.json(410, &expired);
                }
            });
            let cluster = server.connect();
            let mut updates =
                cluster.watch_objects(&ResourceType::pods(), &Query::namespace("shop"));
            let mut pods = Collection::default();
            read_until(&mut updates, &mut pods, "the first list", |pods| {
                names(pods) == ["a", "b", "c"]
            });
            // The app gets only the differences, although the list is complete.
            let mut changed = Vec::new();
            while names(&pods) != ["b", "c", "d"] {
                let update = next(&mut updates).unwrap();
                changed.extend(update.changed.iter().map(|pod| pod.name().to_owned()));
                assert!(!matches!(update.state, WatchState::Interrupted(_)));
                pods.apply(update);
            }
            changed.sort();
            assert_eq!(changed, ["c", "d"]);
        }
    }

    #[test]
    fn a_large_list_arrives_in_pages() {
        let server = FakeServer::start(|request, mut answer: Answer| {
            if request.is_watch() {
                answer.start();
                return answer.wait_for_close();
            }
            assert!(request.query.contains("limit=500"), "{}", request.query);
            if request.query.contains("continue=more") {
                answer.json(200, &list("20", &[pod("b", "2")]));
            } else {
                let mut page = list("20", &[pod("a", "1")]);
                page["metadata"]["continue"] = "more".into();
                answer.json(200, &page);
            }
        });
        let cluster = server.connect();
        let query = Query::namespace("shop");
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &query);
        let mut pods = Collection::default();
        // An empty update must not delay the first objects.
        let first = next(&mut updates).unwrap();
        assert!(!first.changed.is_empty());
        pods.apply(first);
        read_until(&mut updates, &mut pods, "both pages", |pods| {
            pods.state() == &WatchState::Live
        });
        assert_eq!(names(&pods), ["a", "b"]);
        assert_eq!(watched_versions(&server), ["20"]);
        let objects = cluster.objects(&ResourceType::pods(), &query, &Default::default());
        assert_eq!(objects.unwrap().len(), 2);
    }

    #[test]
    fn a_failure_is_visible_until_the_app_connects_again() {
        let is_down = Arc::new(AtomicUsize::new(1));
        let server = FakeServer::start({
            let is_down = is_down.clone();
            move |request, mut answer: Answer| {
                if is_down.load(Ordering::SeqCst) == 1 {
                    let status = json!({"kind": "Status", "message": "pods is forbidden"});
                    answer.json(403, &status);
                } else if request.is_watch() {
                    answer.start();
                    answer.wait_for_close();
                } else {
                    answer.json(200, &list("1", &[]));
                }
            }
        });
        let cluster = server.connect();
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &Query::default());
        let mut pods = Collection::default();
        read_until(&mut updates, &mut pods, "the failure", |pods| {
            let error = Error::Forbidden("pods is forbidden".to_owned());
            pods.state() == &WatchState::Interrupted(error)
        });
        // The pauses grow, so only a manual attempt succeeds at once.
        eventually("some attempts", || (list_count(&server) >= 3).then_some(()));
        is_down.store(0, Ordering::SeqCst);
        let start = Instant::now();
        cluster.reconnect();
        read_until(&mut updates, &mut pods, "the connection", |pods| {
            pods.state() == &WatchState::Live
        });
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn several_namespaces_form_one_collection() {
        let server = FakeServer::start(|request, mut answer: Answer| {
            let namespace = request.path.split('/').nth(4).unwrap().to_owned();
            if request.is_watch() {
                answer.start();
                return answer.wait_for_close();
            }
            let mut pod = pod("a", "1");
            pod["metadata"]["namespace"] = namespace.into();
            answer.json(200, &list("1", &[pod]));
        });
        let cluster = server.connect();
        let query = Query {
            namespaces: Namespaces::Some(vec!["shop".to_owned(), "bank".to_owned()]),
            labels: Some("app=web".to_owned()),
            fields: None,
        };
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &query);
        let mut pods = Collection::default();
        read_until(&mut updates, &mut pods, "both namespaces", |pods| {
            pods.state() == &WatchState::Live
        });
        let namespaces: Vec<_> = pods.items().iter().map(|pod| pod.namespace()).collect();
        assert_eq!(namespaces, [Some("bank"), Some("shop")]);
        for request in server.requests() {
            assert!(request.query.contains("labelSelector=app%3Dweb"));
        }
        // No namespace is a complete selection, too.
        let nothing = Query {
            namespaces: Namespaces::Some(Vec::new()),
            ..Query::default()
        };
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &nothing);
        assert_eq!(next(&mut updates).unwrap().state, WatchState::Live);
    }

    #[test]
    fn a_dropped_watch_leaves_nothing_behind() {
        let server = FakeServer::start(|request, mut answer: Answer| {
            if request.is_watch() {
                answer.start();
                return answer.wait_for_close();
            }
            answer.json(200, &list("1", &[]));
        });
        let cluster = server.connect();
        let engine = cluster.engine.clone();
        let start = || {
            let mut updates = cluster.watch_objects(&ResourceType::pods(), &Query::default());
            let mut pods = Collection::default();
            read_until(&mut updates, &mut pods, "the state", |pods| {
                pods.state() == &WatchState::Live
            });
            updates
        };
        // One stream keeps the threads alive after the app drops the cluster.
        let last = start();
        std::thread::sleep(Duration::from_millis(200));
        let tasks = engine.task_count();
        let others: Vec<_> = (0..9).map(|_| start()).collect();
        assert!(engine.task_count() >= tasks + 9);
        drop((others, cluster));
        eventually("the end of nine watches", || {
            (engine.task_count() <= tasks).then_some(())
        });
        let threads = engine.threads.clone();
        drop(engine);
        assert!(threads.load(Ordering::SeqCst) > 0);
        drop(last);
        eventually("the end of the threads", || {
            (threads.load(Ordering::SeqCst) == 0).then_some(())
        });
    }
}
