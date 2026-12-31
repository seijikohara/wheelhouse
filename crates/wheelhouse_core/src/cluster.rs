//! The entry point of the crate.

use std::{fmt, net::SocketAddr, slice, sync::Arc};

use jiff::Timestamp;
use kube::api::AttachedProcess;

use crate::{
    Context, Control, Error, ShellEnvironment,
    access::{self, Action, Permissions},
    changes::{self, Change, Changed, ReviewedChange},
    check::Check,
    collection::Update,
    connection::Connection,
    discovery::discover,
    drain::{self, DrainOptions, DrainPlan, DrainProgress},
    engine::Engine,
    forward::{ForwardStatus, forward},
    helm::{self, Release, ReleaseContent, ReleaseUpgrade, Releases, ReviewedUpgrade},
    logs::{LogQuery, LogUpdate, read_logs},
    object::Object,
    relations::{self, Event, Relatives},
    request::Call,
    resource::{ObjectRef, Resource, ResourceType},
    rollout::{self, Revision},
    shell::{
        DebugOptions, Shell, ShellEvent, ShellOptions, WindowSize, connect_terminal, open_debugger,
        open_shell,
    },
    table::Row,
    updates::Updates,
    usage::{self, Measurement},
    watch::{Namespaces, Objects, Query, Tables, list, watch},
};

/// A connection to a cluster. The value is cheap to clone, and all clones share
/// the connection.
///
/// The streams and the handles that the functions return keep the connection
/// alive. The threads of the cluster end after the app drops all of them.
#[derive(Clone)]
pub struct Cluster {
    pub(crate) context: Arc<Context>,
    pub(crate) environment: Arc<ShellEnvironment>,
    pub(crate) engine: Arc<Engine>,
}

impl fmt::Debug for Cluster {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Cluster")
            .field("context", &self.context.name)
            .field("is_protected", &self.is_protected())
            .finish_non_exhaustive()
    }
}

/// The version of a cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterVersion {
    /// The version, such as `v1.37.4`.
    pub version: String,
    /// The operating system and the processor of the API server.
    pub platform: String,
}

impl Cluster {
    /// Connects to the cluster of a context, and signs the user in.
    ///
    /// The crate refuses all changes while `is_protected` is true.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings are not complete, if the sign-in fails, or
    /// if the API server does not answer. [`Error::ServerChanged`] means that the
    /// kubeconfig files lead to another server than `context` shows.
    pub fn connect(
        context: &Context,
        environment: &ShellEnvironment,
        is_protected: bool,
        control: &Control,
    ) -> Result<Self, Error> {
        let cluster = Self {
            engine: Engine::start(context, environment, is_protected)?,
            context: Arc::new(context.clone()),
            environment: Arc::new(environment.clone()),
        };
        cluster.version(control)?;
        Ok(cluster)
    }

    /// Returns the context.
    pub fn context(&self) -> &Context {
        &self.context
    }

    /// Returns whether the crate refuses all changes.
    pub fn is_protected(&self) -> bool {
        self.connection().protection.is_on()
    }

    /// Starts or ends the protection. The function also affects the operations that
    /// run at the moment. A running shell continues.
    pub fn set_protected(&self, is_protected: bool) {
        self.connection().protection.set(is_protected);
    }

    /// Ends the protection until a time. The crate compares the clock before each
    /// change, so the protection also returns during a sleep of the computer.
    pub fn allow_changes_until(&self, end: Timestamp) {
        self.connection().protection.allow_until(end);
    }

    /// Connects all watches and logs again, and signs the user in again with the present
    /// kubeconfig. Call the function if the user asks for another attempt, or if the network
    /// changed. The crate calls it after a sleep of the computer.
    ///
    /// All requests fail with [`Error::ServerChanged`] if the kubeconfig leads to another
    /// server.
    pub fn reconnect(&self) {
        self.connection().renew();
    }

    /// Reads the version of the cluster.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn version(&self, control: &Control) -> Result<ClusterVersion, Error> {
        let answer = self.run(control, self.connection().value(&Call::get("/version")))?;
        let text = |field: &str| answer[field].as_str().unwrap_or_default().to_owned();
        Ok(ClusterVersion {
            version: text("gitVersion"),
            platform: text("platform"),
        })
    }

    /// Reads all types of the API, including the types of extensions. The result is
    /// in the order of the sections.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn resources(&self, control: &Control) -> Result<Vec<Resource>, Error> {
        self.run(control, discover(self.connection()))
    }

    /// Follows the objects of a type as a table with the columns of `kubectl`. The
    /// stream starts with all objects. Add each update to a
    /// [`Collection`](crate::Collection).
    ///
    /// The function does not block. The watch ends when the app drops the stream.
    pub fn watch_table(&self, resource: &ResourceType, query: &Query) -> Updates<Update<Row>> {
        let connection = self.engine.connection.clone();
        let (task, receiver) = watch(connection, Tables, resource, query);
        receiver.with_session(self.engine.session(task))
    }

    /// Follows the complete objects of a type, for example to explain problems. A
    /// table needs much less memory for many objects.
    ///
    /// The function does not block. The watch ends when the app drops the stream.
    pub fn watch_objects(&self, resource: &ResourceType, query: &Query) -> Updates<Update<Object>> {
        let connection = self.engine.connection.clone();
        let (task, receiver) = watch(connection, Objects::of(resource), resource, query);
        receiver.with_session(self.engine.session(task))
    }

    /// Reads the complete objects of a type once.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server rejects the request.
    pub fn objects(
        &self,
        resource: &ResourceType,
        query: &Query,
        control: &Control,
    ) -> Result<Vec<Object>, Error> {
        let format = Objects::of(resource);
        self.run(control, list(self.connection(), &format, resource, query))
    }

    /// Reads one object.
    ///
    /// # Errors
    ///
    /// Returns an error if the object does not exist.
    pub fn object(&self, reference: &ObjectRef, control: &Control) -> Result<Object, Error> {
        self.run(control, self.connection().object(reference))
    }

    /// Reads the logs of a pod, or of all pods of an object, such as a deployment
    /// or a service. The lines of all containers arrive in the order of their time.
    ///
    /// The function does not block. The stream ends after the last line, unless the
    /// query follows the logs.
    pub fn logs(&self, object: &ObjectRef, query: &LogQuery) -> Updates<LogUpdate> {
        let connection = self.engine.connection.clone();
        let (task, receiver) = read_logs(connection, object.clone(), query.clone());
        Updates::queue(receiver, self.engine.session(task))
    }

    /// Opens a shell in a container of a pod.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, or if the container does not
    /// run.
    pub fn shell(
        &self,
        pod: &ObjectRef,
        options: &ShellOptions,
        control: &Control,
    ) -> Result<(Shell, Updates<ShellEvent>), Error> {
        let process = self.run(control, open_shell(self.connection(), pod, options))?;
        Ok(self.connect_terminal(process, options.size))
    }

    /// Adds a temporary container to a pod, and opens its shell. The container has
    /// the tools that the other containers can miss. It stays in the pod until the
    /// pod ends.
    ///
    /// The function waits until the image is present. The program can print its
    /// first line before the connection is ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, or if the container does not
    /// start.
    pub fn debug_shell(
        &self,
        pod: &ObjectRef,
        options: &DebugOptions,
        control: &Control,
    ) -> Result<(Shell, Updates<ShellEvent>), Error> {
        let process = self.run(control, open_debugger(self.connection(), pod, options))?;
        Ok(self.connect_terminal(process, options.size))
    }

    fn connect_terminal(
        &self,
        process: AttachedProcess,
        size: WindowSize,
    ) -> (Shell, Updates<ShellEvent>) {
        let connection = self.engine.connection.clone();
        let (shell, task, receiver) = connect_terminal(connection, process, size);
        (shell, Updates::queue(receiver, self.engine.session(task)))
    }

    /// Opens a port of this computer that leads to a pod. The object can be a pod, a
    /// service, or an object with pods, such as a deployment. For a service, `port`
    /// is the port of the service.
    ///
    /// The function returns the local address. `None` as `local_port` selects a free
    /// port. New connections go to another pod if the current one ends. The port
    /// closes when the app drops the stream.
    ///
    /// # Errors
    ///
    /// Returns an error if the object has no pods, or if another program uses the
    /// local port.
    pub fn forward(
        &self,
        object: &ObjectRef,
        port: u16,
        local_port: Option<u16>,
        control: &Control,
    ) -> Result<(SocketAddr, Updates<ForwardStatus>), Error> {
        let connection = self.engine.connection.clone();
        let forward = forward(connection, object, port, local_port);
        let (address, task, receiver) = self.run(control, forward)?;
        Ok((address, receiver.with_session(self.engine.session(task))))
    }

    /// Reads the events of an object. The newest event is first. To follow the
    /// events, watch [`ResourceType::events`] with [`Query::events_of`].
    ///
    /// # Errors
    ///
    /// Returns an error if the API server rejects the request.
    pub fn events(&self, object: &Object, control: &Control) -> Result<Vec<Event>, Error> {
        self.run(control, relations::events(self.connection(), object))
    }

    /// Finds the objects that an object belongs to. The nearest one is first.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn owners(&self, object: &Object, control: &Control) -> Result<Vec<ObjectRef>, Error> {
        self.run(control, relations::owners(self.connection(), object))
    }

    /// Finds the objects that belong to an object. For the built-in types, the
    /// function reads only the types that they create. For all other types, it reads
    /// the metadata of every object that the owner can have, which can take several
    /// seconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn relatives(&self, object: &Object, control: &Control) -> Result<Relatives, Error> {
        self.run(control, relations::relatives(self.connection(), object))
    }

    /// Asks the API server for the effect of a change, and changes nothing. The
    /// function also works for a protected context.
    ///
    /// # Errors
    ///
    /// Returns an error if the change is not valid or not permitted, or if it has a
    /// conflict.
    pub fn preview(&self, change: &Change, control: &Control) -> Result<ReviewedChange, Error> {
        let mut previews = self.preview_all(slice::from_ref(change), control)?;
        previews.remove(0)
    }

    /// Asks the API server for the effect of several changes at the same time, and changes
    /// nothing. The result has the answers in the order of the changes. See
    /// [`Self::preview`].
    ///
    /// The checks of all deletions have a common limit of 10 seconds. A deletion without
    /// an answer then has [`Check::Unavailable`].
    ///
    /// # Errors
    ///
    /// Returns an error if `control` cancels the operation.
    pub fn preview_all(
        &self,
        changes: &[Change],
        control: &Control,
    ) -> Result<Vec<Result<ReviewedChange, Error>>, Error> {
        let namespace = &self.context.namespace;
        let previews = changes::preview(self.connection(), namespace, changes);
        self.run(control, async { Ok(previews.await) })
    }

    /// Runs a change that the user reviewed, and returns its effect. After a failure,
    /// ask for a new preview before another attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, or if the API server rejects
    /// the change. [`Error::Outdated`] means that an object is not the one of the
    /// preview. [`Error::Unconfirmed`] means that the change can be in effect.
    /// [`Error::Partial`] means that some objects of a manifest are changed.
    pub fn perform(
        &self,
        reviewed: &ReviewedChange,
        control: &Control,
    ) -> Result<Vec<Changed>, Error> {
        self.connection().protection.refuse()?;
        let namespace = &self.context.namespace;
        let change = changes::perform(self.connection(), namespace, reviewed);
        self.run(control, change)
    }

    /// Reads the revisions of a deployment, a stateful set, or a daemon set. The
    /// newest revision is first. [`Change::Undo`] restores a revision.
    ///
    /// # Errors
    ///
    /// Returns an error if the type has no history.
    pub fn revisions(&self, object: &ObjectRef, control: &Control) -> Result<Vec<Revision>, Error> {
        self.run(control, async {
            let content = self.connection().object(object).await?;
            rollout::revisions(self.connection(), object, &content).await
        })
    }

    /// Finds the pods that [`Self::drain`] deletes.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server rejects the request.
    pub fn pods_to_drain(&self, node: &str, control: &Control) -> Result<DrainPlan, Error> {
        self.run(control, drain::plan(self.connection(), node))
    }

    /// Asks the API server whether it accepts the eviction of each pod of a plan, and
    /// changes nothing. The result has the answers in the order of the pods.
    ///
    /// The API server checks each eviction alone, so a disruption budget can allow each of
    /// them, but not all at the same time. The checks have a common limit of 10 seconds. A
    /// pod without an answer then has [`Check::Unavailable`].
    ///
    /// # Errors
    ///
    /// Returns an error if `control` cancels the operation.
    pub fn check_evictions(
        &self,
        plan: &DrainPlan,
        control: &Control,
    ) -> Result<Vec<Check>, Error> {
        let checks = drain::check_evictions(self.connection(), plan);
        self.run(control, async { Ok(checks.await) })
    }

    /// Forbids new pods on a node, and deletes the present ones. The function respects
    /// the disruption budgets, so it can wait for a long time. It calls `report` about
    /// once per second on the calling thread. It repeats its requests during a short
    /// interruption of the network.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, if the options do not allow the
    /// deletion of a pod, or if another node has the name now. In these cases, the
    /// node does not change. [`Error::DrainStopped`] means that the drain ended after
    /// the change of the node, also because of a cancellation. The node then still
    /// forbids new pods.
    pub fn drain(
        &self,
        plan: &DrainPlan,
        options: &DrainOptions,
        control: &Control,
        report: impl FnMut(DrainProgress),
    ) -> Result<(), Error> {
        self.connection().protection.refuse()?;
        // The drain observes `control` itself, because its result contains the state.
        let drain = drain::drain(self.connection(), plan, options, control, report);
        self.run(&Control::default(), drain)
    }

    /// Reads the permissions of the user in a namespace. One call answers the
    /// questions for all actions in the namespace.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn permissions(&self, namespace: &str, control: &Control) -> Result<Permissions, Error> {
        self.run(control, access::permissions(self.connection(), namespace))
    }

    /// Asks whether the user can perform an action. `None` as `namespace` means all
    /// namespaces.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server does not answer.
    pub fn is_allowed(
        &self,
        namespace: Option<&str>,
        action: &Action,
        control: &Control,
    ) -> Result<bool, Error> {
        let answer = access::is_allowed(self.connection(), namespace, action);
        self.run(control, answer)
    }

    /// Reads the measured usage of all nodes. metrics-server measures about every 15
    /// seconds. Combine the result with [`NodeUsage`](crate::NodeUsage).
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoMetrics`] if the cluster has no metrics server.
    pub fn measure_nodes(&self, control: &Control) -> Result<Vec<Measurement>, Error> {
        self.run(control, usage::measure_nodes(self.connection()))
    }

    /// Reads the measured usage of pods. Combine the result with
    /// [`PodUsage`](crate::PodUsage).
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoMetrics`] if the cluster has no metrics server.
    pub fn measure_pods(
        &self,
        query: &Query,
        control: &Control,
    ) -> Result<Vec<Measurement>, Error> {
        self.run(control, usage::measure_pods(self.connection(), query))
    }

    /// Reads the newest revision of all Helm releases in Secrets and in ConfigMaps.
    /// [`Release::problem`] marks the releases that the crate cannot use.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server rejects the requests. A missing permission for
    /// one of the two types is not an error.
    pub fn releases(&self, namespaces: &Namespaces, control: &Control) -> Result<Releases, Error> {
        self.run(control, helm::releases(self.connection(), namespaces))
    }

    /// Reads all revisions of a Helm release. The newest revision is first.
    ///
    /// # Errors
    ///
    /// Returns an error if the API server rejects the request.
    pub fn release_history(
        &self,
        release: &Release,
        control: &Control,
    ) -> Result<Vec<Release>, Error> {
        let history = helm::history(self.connection(), release);
        self.run(control, history)
    }

    /// Reads the values and the manifest of a revision of a Helm release.
    ///
    /// # Errors
    ///
    /// Returns an error if the revision no longer exists.
    pub fn release_content(
        &self,
        release: &Release,
        control: &Control,
    ) -> Result<ReleaseContent, Error> {
        self.run(control, helm::content(self.connection(), release))
    }

    /// Returns whether the user installed the command `helm`. The app needs it for
    /// changes of releases.
    pub fn has_helm(&self) -> bool {
        helm::is_installed(&self.environment)
    }

    /// Returns a Helm release to the given old revision with the command `helm`. Helm ends at
    /// once after a cancellation, so the release can keep the state `pending-rollback`.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, if `helm` is not installed, or if
    /// it fails. [`Error::Outdated`] means that another release has the name now.
    /// [`Error::SignInEnds`] means that the user must accept the end of the sign-in first.
    /// `accepted_end` is the accepted time.
    pub fn roll_back_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        let command = helm::Command::RollBack(release);
        let work = command.prepare(self.connection(), &self.context, accepted_end);
        self.change_release(work, control)
    }

    /// Deletes a Helm release and its objects with the command `helm`. Helm ends at once after
    /// a cancellation, so the release can keep the state `uninstalling` and some objects.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, if `helm` is not installed, or if
    /// it fails. [`Error::Outdated`] means that another release has the name now. See
    /// [`Self::roll_back_release`] for [`Error::SignInEnds`] and `accepted_end`.
    pub fn uninstall_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        let command = helm::Command::Uninstall(release);
        let work = command.prepare(self.connection(), &self.context, accepted_end);
        self.change_release(work, control)
    }

    /// Returns the effect of an upgrade of a Helm release without performing it. The
    /// command `helm` reads the chart, and the API server checks the objects.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, if `helm` is not installed, or if
    /// it fails. [`Error::Outdated`] means that the release changed at the same time.
    pub fn preview_upgrade(
        &self,
        upgrade: &ReleaseUpgrade,
        control: &Control,
    ) -> Result<ReviewedUpgrade, Error> {
        let work = helm::preview(self.connection(), &self.environment, &self.context, upgrade);
        self.run_helm(work, control)
    }

    /// Installs the reviewed version of a chart with the reviewed values. After a
    /// cancellation, Helm has [`HELM_STOP_TIME`](crate::HELM_STOP_TIME) to store the state of
    /// the release. Otherwise, the release keeps the state `pending-upgrade`.
    ///
    /// # Errors
    ///
    /// Returns an error if the context is protected, if `helm` is not installed, or if
    /// it fails. [`Error::Outdated`] means that the release changed after the review. See
    /// [`Self::roll_back_release`] for [`Error::SignInEnds`] and `accepted_end`.
    pub fn upgrade_release(
        &self,
        reviewed: &ReviewedUpgrade,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        let work = helm::prepare_upgrade(self.connection(), &self.context, reviewed, accepted_end);
        self.change_release(work, control)
    }

    /// Prepares and performs a change of a release. A cancellation ends the preparation at
    /// once.
    fn change_release<'a>(
        &self,
        prepare: impl Future<Output = Result<helm::Program<'a>, Error>>,
        control: &Control,
    ) -> Result<(), Error> {
        let program = self.run_helm(prepare, control)?;
        self.engine
            .finish(program.perform(&self.environment, control))
    }

    fn run_helm<T>(
        &self,
        work: impl Future<Output = Result<T, Error>>,
        control: &Control,
    ) -> Result<T, Error> {
        // Helm does not use the connection of this crate, so it needs its own check.
        self.connection().protection.refuse()?;
        self.context.check_server()?;
        self.run(control, work)
    }

    fn connection(&self) -> &Connection {
        &self.engine.connection
    }

    pub(crate) fn run<T>(
        &self,
        control: &Control,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        self.engine.run(control, work)
    }
}
