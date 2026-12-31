//! The state of one open context.

use std::{
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_channel::oneshot;
use futures_util::{
    FutureExt as _, StreamExt as _,
    future::{LocalBoxFuture, Shared},
};
use gpui_kit::{App, AppContext as _, Context as ViewContext, EventEmitter, SharedString, Task};
use jiff::{SignedDuration, Timestamp};
use wheelhouse_core::{
    Action, ClusterVersion, Collection, Context, Control, Error, Namespaces, Object, ObjectKey,
    ObjectRef, Permissions, Query, ReleaseContent, Resource, ResourceType, WatchState,
};
use wheelhouse_insight::{self as insight, DIAGNOSED_KINDS, Summary, summarize};

use super::{
    Insight, KindId,
    insight::{Input, RESOLVED_TIME},
    kinds,
    proposal::HelmChange,
    usage::Usage,
};
use crate::{
    engine::{Api, Engine},
    quit::Delay,
    settings::Settings,
};

/// The time between two explanations of the objects.
const EXPLANATION_INTERVAL: Duration = Duration::from_secs(1);
/// The time for which the user can change a protected cluster.
pub const UNLOCK_TIME: Duration = Duration::from_mins(15);

/// The time between two comparisons of the clock with the end of [`UNLOCK_TIME`].
/// Timers stop while the Mac sleeps, but the clock does not.
pub const UNLOCK_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// The state of the connection.
pub enum Connection {
    /// The app does not connect before the user asks for it.
    Off,
    Connecting(Control),
    Failed(Error),
    On(Arc<dyn Api>),
}

/// The objects of a type that the explanations read.
struct Watch {
    resource: ResourceType,
    objects: Collection<Object>,
    _task: Task<()>,
}

/// A part of the details.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailTab {
    #[default]
    Overview,
    Logs,
    Shell,
    Yaml,
    Events,
    Relations,
}

/// A place in the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Attention,
    Kind(ResourceType),
    /// The details of an object beside the present page.
    Object(ObjectRef, DetailTab),
    /// The log of a container before its last restart.
    CrashLog(ObjectRef, String),
    /// The question for a port of an object.
    Port(ObjectRef),
    Releases,
    Comparison(Option<ObjectRef>),
}

/// Something that the window must do.
#[derive(Clone, Debug)]
pub enum ClusterEvent {
    Show(Destination),
    /// The connection is ready, or the namespaces are different.
    Restarted,
    /// Helm worked on a release. No watch reports the changes of releases.
    ReleasesChanged,
    /// The user wants to create deleted objects again.
    CreateAgain(Vec<Object>),
    /// The user wants to change the chart or the values of a release.
    UpgradeRelease(Box<ReleaseContent>),
    /// A context leads to another server than at the time of its selection, so the user
    /// must select it again.
    ServerChanged,
}

/// An open context.
pub struct ClusterModel {
    engine: Arc<dyn Engine>,
    context: Context,
    id: String,
    connection: Connection,
    version: Option<ClusterVersion>,
    resources: Vec<Resource>,
    namespaces: Namespaces,
    watches: BTreeMap<KindId, Watch>,
    /// The numbers of the objects that only a page watches.
    counts: HashMap<KindId, usize>,
    insight: Insight,
    is_stale: bool,
    explanation: Option<Task<()>>,
    /// The time of the last contact, if the connection is interrupted.
    interrupted_at: Option<Timestamp>,
    usage: Usage,
    permissions: HashMap<String, Permissions>,
    /// The end of the time in which the user can change a protected cluster.
    unlocked_until: Option<Timestamp>,
    /// The changes that did not end yet, and some that ended.
    changes: Vec<Weak<ActiveChange>>,
    _unlock: Option<Task<()>>,
    _measurement: Option<Task<()>>,
}

/// A change of the user that did not end yet.
pub struct ActiveChange {
    /// `None` means that the app performs the change without `helm`.
    pub helm: Option<HelmChange>,
    control: Control,
    end: Shared<LocalBoxFuture<'static, bool>>,
}

impl ActiveChange {
    pub fn stop(&self) {
        self.control.cancel();
    }

    /// Waits for the end of the change, and returns whether it succeeded.
    pub fn end(&self) -> impl Future<Output = bool> + use<> {
        self.end.clone()
    }
}

/// Marks a change as running until the caller drops the value.
#[must_use]
pub struct RunningChange {
    _change: Rc<ActiveChange>,
    end: oneshot::Sender<bool>,
    /// Without the output of the app, `helm` ends in the middle of its work. The app must
    /// not quit before the end of the program.
    _delay: Option<Delay>,
}

impl RunningChange {
    pub fn finish(self, is_successful: bool) {
        // Nobody has to wait for the result.
        let _ = self.end.send(is_successful);
    }
}

impl EventEmitter<ClusterEvent> for ClusterModel {}

impl ClusterModel {
    pub fn new(engine: Arc<dyn Engine>, context: Context, cx: &mut ViewContext<Self>) -> Self {
        cx.observe_global::<Settings>(|this, cx| this.apply_protection(cx))
            .detach();
        let id = context.id();
        let saved = Settings::get(cx).contexts.get(&id);
        let namespaces = match saved.and_then(|values| values.namespaces.clone()) {
            Some(names) if names.is_empty() => Namespaces::All,
            Some(names) => Namespaces::Some(names),
            None => Namespaces::Some(vec![context.namespace.clone()]),
        };
        Self {
            engine,
            context,
            id,
            connection: Connection::Off,
            version: None,
            resources: Vec::new(),
            namespaces,
            watches: BTreeMap::new(),
            counts: HashMap::new(),
            insight: Insight::default(),
            is_stale: false,
            explanation: None,
            interrupted_at: None,
            usage: Usage::default(),
            permissions: HashMap::new(),
            unlocked_until: None,
            changes: Vec::new(),
            _unlock: None,
            _measurement: None,
        }
    }

    pub fn context(&self) -> &Context {
        &self.context
    }

    /// Returns the way to other contexts.
    pub fn engine(&self) -> &Arc<dyn Engine> {
        &self.engine
    }

    /// Returns the identity of the context in the settings.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn api(&self) -> Option<Arc<dyn Api>> {
        match &self.connection {
            Connection::On(api) => Some(api.clone()),
            _ => None,
        }
    }

    pub fn version(&self) -> Option<&ClusterVersion> {
        self.version.as_ref()
    }

    /// Returns the types that the window lists.
    pub fn resources(&self) -> &[Resource] {
        &self.resources
    }

    pub fn resource(&self, id: &KindId) -> Option<&Resource> {
        self.resources
            .iter()
            .find(|resource| KindId::of(&resource.resource) == *id)
    }

    pub fn namespaces(&self) -> &Namespaces {
        &self.namespaces
    }

    pub fn insight(&self) -> &Insight {
        &self.insight
    }

    pub fn usage(&self) -> &Usage {
        &self.usage
    }

    /// Connects, and signs the user in. A new call replaces the previous attempt.
    pub fn connect(&mut self, cx: &mut ViewContext<Self>) {
        self.disconnect(cx);
        let control = Control::default();
        self.connection = Connection::Connecting(control.clone());
        let (engine, context) = (self.engine.clone(), self.context.clone());
        let is_protected = self.is_protected(cx);
        let attempt = control.clone();
        let work = cx.background_spawn(async move {
            let api = engine.connect(&context, is_protected, &control)?;
            let resources = api.resources(&control)?;
            // The version is only information, so its absence is no failure.
            let version = api.version(&control).ok();
            Ok((api, kinds::listed(resources), version))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // The user can close the context at any time.
            let _ = this.update(cx, |this, cx| {
                if attempt.is_canceled() {
                    return;
                }
                match result {
                    Ok((api, resources, version)) => {
                        this.connection = Connection::On(api);
                        this.resources = resources;
                        this.version = version;
                        let id = this.id.clone();
                        Settings::update(cx, |values| {
                            values.context(&id).used_at = Some(Timestamp::now().as_second());
                        });
                        this.apply_protection(cx);
                        this.start(cx);
                    }
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ends all work for the context.
    pub fn disconnect(&mut self, cx: &mut ViewContext<Self>) {
        if let Connection::Connecting(control) = &self.connection {
            control.cancel();
        }
        self.connection = Connection::Off;
        self.stop();
        self.resources.clear();
        cx.notify();
    }

    fn fail(&mut self, error: Error, cx: &mut ViewContext<Self>) {
        if matches!(error, Error::ServerChanged { .. }) {
            cx.emit(ClusterEvent::ServerChanged);
        }
        self.connection = Connection::Failed(error);
        cx.notify();
    }

    /// Ends the connection for a reason, such as another server behind the context.
    pub fn leave(&mut self, reason: Error, cx: &mut ViewContext<Self>) {
        self.disconnect(cx);
        self.fail(reason, cx);
    }

    /// Returns the error of work that needs a connection.
    pub fn no_connection(&self) -> Error {
        let name = &self.context.name;
        Error::NotPossible(format!("{name} is not connected. Connect again first"))
    }

    /// Asks the cluster for all values again, and signs the user in again with the present
    /// kubeconfig.
    pub fn reconnect(&mut self, cx: &mut ViewContext<Self>) {
        match self.api() {
            Some(api) => api.reconnect(),
            None => self.connect(cx),
        }
    }

    fn stop(&mut self) {
        self.watches.clear();
        self.counts.clear();
        self.insight = Insight::default();
        self.explanation = None;
        self.interrupted_at = None;
        self.usage.forget_latest();
        self.permissions.clear();
        self._measurement = None;
    }

    /// Follows the objects in the selected namespaces.
    fn start(&mut self, cx: &mut ViewContext<Self>) {
        self.stop();
        let Some(api) = self.api() else { return };
        let query = self.query();
        for (group, kind) in DIAGNOSED_KINDS {
            let id = KindId::new(group, kind);
            let Some(resource) = self.resource(&id).map(|known| known.resource.clone()) else {
                continue;
            };
            let mut updates = api.watch_objects(&resource, &query);
            let task = cx.spawn({
                let id = id.clone();
                async move |this, cx| {
                    while let Some(update) = updates.next().await {
                        let is_open = this.update(cx, |this, cx| {
                            if let Some(watch) = this.watches.get_mut(&id) {
                                watch.objects.apply(update);
                                let moved = match watch.objects.state() {
                                    WatchState::Interrupted(
                                        error @ Error::ServerChanged { .. },
                                    ) => Some(error.clone()),
                                    _ => None,
                                };
                                if let Some(error) = moved {
                                    return this.leave(error, cx);
                                }
                                this.interrupted_at = match this.interruption() {
                                    Some(_) => this.interrupted_at.or(Some(Timestamp::now())),
                                    None => None,
                                };
                                this.explain(cx);
                                cx.notify();
                            }
                        });
                        if is_open.is_err() {
                            return;
                        }
                    }
                }
            });
            let watch = Watch {
                resource,
                objects: Collection::default(),
                _task: task,
            };
            self.watches.insert(id, watch);
        }
        self.read_permissions(cx);
        self.measure(cx);
        cx.emit(ClusterEvent::Restarted);
    }

    /// Returns the query for the selected namespaces.
    pub fn query(&self) -> Query {
        Query {
            namespaces: self.namespaces.clone(),
            ..Query::default()
        }
    }

    pub fn set_namespaces(&mut self, namespaces: Namespaces, cx: &mut ViewContext<Self>) {
        if self.namespaces == namespaces {
            return;
        }
        self.namespaces = namespaces;
        let names = match &self.namespaces {
            Namespaces::All => Vec::new(),
            Namespaces::Some(names) => names.clone(),
        };
        let id = self.id.clone();
        Settings::update(cx, |values| values.context(&id).namespaces = Some(names));
        self.start(cx);
        cx.notify();
    }

    /// Returns the names of all namespaces, if the user can read them.
    pub fn namespace_names(&self) -> Vec<String> {
        self.objects(&KindId::new("", "Namespace"))
            .iter()
            .map(|namespace| namespace.name().to_owned())
            .collect()
    }

    /// Returns the selected namespaces for a button, such as "All namespaces".
    pub fn namespace_label(&self) -> SharedString {
        match &self.namespaces {
            Namespaces::All => "All namespaces".into(),
            Namespaces::Some(names) => match names.as_slice() {
                [] => "No namespace".into(),
                [name] => name.clone().into(),
                [first, rest @ ..] => format!("{first} and {} more", rest.len()).into(),
            },
        }
    }

    /// Returns the selected namespaces for the middle of a sentence, such as "all
    /// namespaces".
    pub fn namespace_phrase(&self) -> SharedString {
        match &self.namespaces {
            Namespaces::All => "all namespaces".into(),
            Namespaces::Some(names) if names.is_empty() => "no namespace".into(),
            Namespaces::Some(_) => self.namespace_label(),
        }
    }

    /// Returns the known objects of a type. Only the types that the explanations read
    /// have objects here.
    pub fn objects(&self, id: &KindId) -> &[Arc<Object>] {
        self.watches
            .get(id)
            .map(|watch| watch.objects.items())
            .unwrap_or_default()
    }

    pub fn object(&self, id: &KindId, key: &ObjectKey) -> Option<&Arc<Object>> {
        self.watches.get(id)?.objects.get(key)
    }

    /// Returns the state of a known object in words.
    pub fn summary(&self, id: &KindId, key: &ObjectKey, now: Timestamp) -> Option<Summary> {
        let summary = summarize(self.object(id, key)?.json(), now);
        (!summary.text.is_empty()).then_some(summary)
    }

    /// Returns all known objects with their types, for the search.
    pub fn all_objects(&self) -> impl Iterator<Item = (&ResourceType, &Arc<Object>)> {
        self.watches
            .iter()
            .filter(|(id, _)| id.kind != "Event")
            .flat_map(|(_, watch)| {
                let objects = watch.objects.items().iter();
                objects.map(|object| (&watch.resource, object))
            })
    }

    /// Returns the number of objects of a type, if the app knows it.
    pub fn count(&self, id: &KindId) -> Option<usize> {
        let watch = self.watches.get(id).map(|watch| &watch.objects);
        watch
            .filter(|objects| *objects.state() == WatchState::Live)
            .map(|objects| objects.items().len())
            .or_else(|| self.counts.get(id).copied())
    }

    /// Remembers the number of objects that a page counted.
    pub fn set_count(&mut self, id: KindId, count: usize, cx: &mut ViewContext<Self>) {
        if self.counts.insert(id, count) != Some(count) {
            cx.notify();
        }
    }

    /// Returns the reason why the user cannot read a type.
    pub fn refusal(&self, id: &KindId) -> Option<SharedString> {
        if let Some(WatchState::Interrupted(error @ Error::Forbidden(_))) =
            self.watches.get(id).map(|watch| watch.objects.state())
        {
            return Some(error.to_string().into());
        }
        let resource = &self.resource(id)?.resource;
        let action = Action::new("list", resource.clone());
        // The rules of each namespace contain the permissions for the whole cluster.
        let namespaces = self.permission_namespaces();
        let is_refused = !namespaces.is_empty()
            && namespaces.iter().all(|namespace| {
                let permissions = self.permissions.get(namespace);
                permissions.and_then(|permissions| permissions.allow(&action)) == Some(false)
            });
        is_refused.then(|| format!("You have no permission to list {}", resource.plural).into())
    }

    /// Returns the reason why the objects can be older than the cluster. A missing
    /// permission is no interruption.
    pub fn interruption(&self) -> Option<&Error> {
        self.watches
            .values()
            .find_map(|watch| match watch.objects.state() {
                WatchState::Interrupted(Error::Forbidden(_)) => None,
                WatchState::Interrupted(error) => Some(error),
                WatchState::Loading | WatchState::Live => None,
            })
    }

    /// Returns the time of the last contact, if the connection is interrupted.
    pub fn interrupted_at(&self) -> Option<Timestamp> {
        self.interrupted_at
    }

    /// Returns whether the relations contain all present objects of a type.
    pub fn knows_all(&self, id: &KindId) -> bool {
        let watch = self.watches.get(id);
        let is_live = watch.is_some_and(|watch| *watch.objects.state() == WatchState::Live);
        is_live && self.insight.is_ready() && self.interruption().is_none()
    }

    /// Returns the names of the explained types that the user cannot read.
    pub fn unreadable_kinds(&self) -> Vec<SharedString> {
        self.watches
            .values()
            .filter(|watch| {
                let state = watch.objects.state();
                matches!(state, WatchState::Interrupted(Error::Forbidden(_)))
            })
            .map(|watch| kinds::plural(&watch.resource))
            .collect()
    }

    /// Converts a reference of an explanation. Returns `None` for an unknown type.
    pub fn resolve(&self, object: &insight::ObjectRef) -> Option<ObjectRef> {
        let resource = self.resource(&KindId::new(&object.group, &object.kind))?;
        Some(ObjectRef::new(
            resource.resource.clone(),
            object.namespace.as_deref(),
            &object.name,
        ))
    }

    /// Shows a place in the window.
    pub fn show(&self, destination: Destination, cx: &mut ViewContext<Self>) {
        cx.emit(ClusterEvent::Show(destination));
    }

    /// Explains the objects again after a change, at most once in a second.
    fn explain(&mut self, cx: &mut ViewContext<Self>) {
        self.is_stale = true;
        if self.explanation.is_some() {
            return;
        }
        self.explanation = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some(input)) = this.update(cx, |this, _| this.next_input()) {
                let work = cx.background_spawn(async move { input.explain(Timestamp::now()) });
                let output = work.await;
                let updated = this.update(cx, |this, cx| {
                    this.insight.apply(output, Instant::now());
                    if this
                        .insight
                        .items()
                        .iter()
                        .any(|item| item.resolved_at.is_some())
                    {
                        this.forget_resolved_later(cx);
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(EXPLANATION_INTERVAL).await;
            }
        }));
    }

    /// Returns the objects for the next explanation. Without the first objects of all
    /// types, an explanation could report objects as missing that arrive later. During an
    /// interruption, it could report a problem as resolved that still exists.
    fn next_input(&mut self) -> Option<Input> {
        let is_loading = self
            .watches
            .values()
            .any(|watch| *watch.objects.state() == WatchState::Loading);
        if !self.is_stale || is_loading || self.interruption().is_some() {
            self.explanation = None;
            return None;
        }
        self.is_stale = false;
        let kinds = self.watches.iter().map(|(id, watch)| {
            let is_complete = *watch.objects.state() == WatchState::Live;
            (id.clone(), watch.objects.items().to_vec(), is_complete)
        });
        Some(Input {
            kinds: kinds.collect(),
        })
    }

    fn forget_resolved_later(&self, cx: &mut ViewContext<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESOLVED_TIME).await;
            let _ = this.update(cx, |this, cx| {
                this.insight.forget_resolved(Instant::now());
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the resource usage until the connection ends.
    fn measure(&mut self, cx: &mut ViewContext<Self>) {
        let Some(api) = self.api() else { return };
        let query = self.query();
        self._measurement = Some(cx.spawn(async move |this, cx| {
            loop {
                let (api, query) = (api.clone(), query.clone());
                let work = cx.background_spawn(async move {
                    let control = Control::default();
                    let nodes = api.measure_nodes(&control);
                    (api.measure_pods(&query, &control), nodes)
                });
                let (pods, nodes) = work.await;
                let interval = this.update(cx, |this, cx| {
                    this.usage.record(pods, nodes, Instant::now());
                    cx.notify();
                    Settings::get(cx).metrics_interval
                });
                let Ok(seconds) = interval else { return };
                let interval = Duration::from_secs(u64::from(seconds));
                cx.background_executor().timer(interval).await;
            }
        }));
    }

    /// Returns the namespaces whose permissions the app reads. The namespace of the
    /// context stands for all, because its rules contain those for the whole cluster.
    fn permission_namespaces(&self) -> Vec<String> {
        match &self.namespaces {
            Namespaces::Some(names) => names.clone(),
            Namespaces::All => vec![self.context.namespace.clone()],
        }
    }

    /// Reads the permissions in the selected namespaces.
    fn read_permissions(&mut self, cx: &mut ViewContext<Self>) {
        let Some(api) = self.api() else { return };
        let names = self.permission_namespaces();
        cx.spawn(async move |this, cx| {
            for name in names {
                let (api, namespace) = (api.clone(), name.clone());
                let work =
                    cx.background_spawn(
                        async move { api.permissions(&namespace, &Control::default()) },
                    );
                let result = work.await;
                let updated = this.update(cx, |this, cx| {
                    match result {
                        Ok(permissions) => {
                            this.permissions.insert(name, permissions);
                        }
                        // The cluster still checks each request.
                        Err(error) => log::warn!("The permissions are not available: {error}"),
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Returns whether the user can perform an action. `None` means that the app does
    /// not know it, and the cluster decides.
    ///
    /// The permission can be different in each namespace. The app therefore does not
    /// decide while it shows all namespaces, or if an action affects several of them,
    /// such as a drain.
    pub fn is_allowed(&self, action: &Action, namespace: Option<&str>) -> Option<bool> {
        let permissions = match (namespace, &self.namespaces) {
            // The rules of each namespace contain the permissions for the whole cluster.
            _ if !action.resource.is_namespaced => self.permissions.values().next(),
            (Some(namespace), Namespaces::Some(_)) => self.permissions.get(namespace),
            (Some(_), Namespaces::All) | (None, _) => None,
        };
        permissions?.allow(action)
    }

    /// Returns the reason why the user cannot perform an action, for the explanation of
    /// a disabled button.
    pub fn obstacle(
        &self,
        action: &Action,
        namespace: Option<&str>,
        cx: &gpui_kit::App,
    ) -> Option<SharedString> {
        if self.is_protected(cx) {
            return Some(self.protection_notice());
        }
        self.refusal_of(action, namespace)
    }

    /// Explains why the app refuses all changes of a protected cluster.
    pub fn protection_notice(&self) -> SharedString {
        let name = &self.context.name;
        format!("{name} is protected. Allow changes at the top first.").into()
    }

    /// Returns the missing permission for an action in words.
    pub fn refusal_of(&self, action: &Action, namespace: Option<&str>) -> Option<SharedString> {
        if self.is_allowed(action, namespace) != Some(false) {
            return None;
        }
        let part = action.subresource.as_ref();
        let part = part.map(|part| format!("/{part}")).unwrap_or_default();
        Some(
            format!(
                "You have no permission to {} {}{part}.",
                action.verb, action.resource.plural
            )
            .into(),
        )
    }

    /// Returns whether the app refuses all changes at the moment.
    pub fn is_protected(&self, cx: &gpui_kit::App) -> bool {
        self.has_protection(cx) && self.unlocked_until().is_none()
    }

    /// Returns whether the context has a protection, even if it is off for some time.
    pub fn has_protection(&self, cx: &gpui_kit::App) -> bool {
        Settings::get(cx).is_protected(&self.context)
    }

    /// Returns the end of the time in which the user can change a protected cluster.
    pub fn unlocked_until(&self) -> Option<Timestamp> {
        self.unlocked_until.filter(|end| Timestamp::now() < *end)
    }

    /// Returns the connection for a change. The protection returns first if its time
    /// is over, because no timer ends during the sleep of the Mac.
    pub fn api_for_change(&mut self, cx: &mut ViewContext<Self>) -> Option<Arc<dyn Api>> {
        if self.unlocked_until.is_some() && self.unlocked_until().is_none() {
            self.lock(cx);
        }
        self.api()
    }

    /// Marks a change as running until the caller drops the result. `control` ends the change.
    pub fn begin_change(
        &mut self,
        helm: Option<HelmChange>,
        control: Control,
        cx: &mut App,
    ) -> RunningChange {
        let delay = helm.is_some().then(|| Delay::new(cx));
        let (sender, receiver) = oneshot::channel();
        let end = receiver.map(|result| result.unwrap_or(false));
        let change = Rc::new(ActiveChange {
            helm,
            control,
            end: end.boxed_local().shared(),
        });
        self.changes.retain(|change| change.strong_count() > 0);
        self.changes.push(Rc::downgrade(&change));
        RunningChange {
            _change: change,
            end: sender,
            _delay: delay,
        }
    }

    /// Returns the changes of the user that did not end yet.
    pub fn running_changes(&self) -> impl Iterator<Item = Rc<ActiveChange>> {
        self.changes.iter().filter_map(Weak::upgrade)
    }

    /// Allows changes for some time.
    pub fn unlock(&mut self, cx: &mut ViewContext<Self>) {
        let time = SignedDuration::try_from(UNLOCK_TIME).unwrap_or_default();
        self.unlocked_until = Some(Timestamp::now() + time);
        self._unlock = Some(cx.spawn(async move |this, cx| {
            let mut waited = Duration::ZERO;
            let mut is_unlocked = true;
            // The clock can go back, so the timers limit the time too.
            while is_unlocked && waited < UNLOCK_TIME {
                cx.background_executor().timer(UNLOCK_CHECK_INTERVAL).await;
                waited += UNLOCK_CHECK_INTERVAL;
                let is_open = this.read_with(cx, |this, _| this.unlocked_until().is_some());
                is_unlocked = is_open.unwrap_or_default();
            }
            let _ = this.update(cx, |this, cx| this.lock(cx));
        }));
        self.apply_protection(cx);
    }

    /// Lets the time for changes end without a timer, such as during a sleep.
    #[cfg(test)]
    pub fn end_unlock_time(&mut self) {
        self.unlocked_until = Some(Timestamp::now());
    }

    /// Forbids changes again.
    pub fn lock(&mut self, cx: &mut ViewContext<Self>) {
        self.unlocked_until = None;
        self._unlock = None;
        self.apply_protection(cx);
    }

    fn apply_protection(&mut self, cx: &mut ViewContext<Self>) {
        if let Some(api) = self.api() {
            match self.unlocked_until() {
                // A change can run while the Mac wakes up, and before the next timer ends.
                Some(end) if self.has_protection(cx) => api.allow_changes_until(end),
                _ => api.set_protected(self.is_protected(cx)),
            }
        }
        cx.notify();
    }
}
