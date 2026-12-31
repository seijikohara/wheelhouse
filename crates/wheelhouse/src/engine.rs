//! Everything that the window reads and changes outside of the app.
//!
//! The tests and the pictures replace [`Terminal`] with invented clusters, so they
//! read no kubeconfig file and connect to no cluster.

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use futures_util::{StreamExt as _, stream::BoxStream};
use jiff::Timestamp;
use wheelhouse_core::{
    Action, Change, Changed, Check, Cluster, ClusterVersion, Context, Control, DebugOptions,
    DrainOptions, DrainPlan, DrainProgress, Error, Event, ForwardStatus, KubeconfigSource,
    LogQuery, LogUpdate, Measurement, Namespaces, Object, ObjectRef, Permissions, Query, Release,
    ReleaseContent, ReleaseUpgrade, Releases, Resource, ResourceType, ReviewedChange,
    ReviewedUpgrade, Revision, Row, Shell, ShellEnvironment, ShellEvent, ShellOptions, Update,
    WindowSize,
};

/// A stream that ends its work on drop.
pub type Stream<T> = BoxStream<'static, T>;

/// The contexts of one kubeconfig source, or the reason why they are not readable.
#[derive(Clone, Debug)]
pub struct ContextGroup {
    /// The files of the source.
    pub files: Vec<PathBuf>,
    pub contexts: Result<Vec<Context>, Error>,
}

/// The functions that find the clusters and connect to them. All of them block.
#[allow(
    clippy::missing_errors_doc,
    reason = "the functions of the engine describe their errors"
)]
pub trait Engine: Send + Sync + 'static {
    /// Reads the contexts of the terminal, and then those of the added files.
    fn contexts(&self, added: &[PathBuf]) -> Vec<ContextGroup>;
    fn connect(
        &self,
        context: &Context,
        is_protected: bool,
        control: &Control,
    ) -> Result<Arc<dyn Api>, Error>;
}

/// The keyboard of a program in a container.
pub trait Keyboard: Send + 'static {
    fn write(&self, bytes: Vec<u8>);
    fn resize(&self, size: WindowSize);
}

/// A shell with its output.
pub type OpenShell = (Box<dyn Keyboard>, Stream<ShellEvent>);

/// The functions of a connected cluster. The functions with a [`Control`] block.
///
/// [`Cluster`] documents each function.
#[allow(
    clippy::missing_errors_doc,
    reason = "the functions of the engine describe their errors"
)]
pub trait Api: Send + Sync + 'static {
    fn set_protected(&self, is_protected: bool);
    fn allow_changes_until(&self, end: Timestamp);
    fn reconnect(&self);
    fn version(&self, control: &Control) -> Result<ClusterVersion, Error>;
    fn resources(&self, control: &Control) -> Result<Vec<Resource>, Error>;
    fn watch_table(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Row>>;
    fn watch_objects(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Object>>;
    fn objects(
        &self,
        resource: &ResourceType,
        query: &Query,
        control: &Control,
    ) -> Result<Vec<Object>, Error>;
    fn object(&self, reference: &ObjectRef, control: &Control) -> Result<Object, Error>;
    fn logs(&self, object: &ObjectRef, query: &LogQuery) -> Stream<LogUpdate>;
    fn shell(
        &self,
        pod: &ObjectRef,
        options: &ShellOptions,
        control: &Control,
    ) -> Result<OpenShell, Error>;
    fn debug_shell(
        &self,
        pod: &ObjectRef,
        options: &DebugOptions,
        control: &Control,
    ) -> Result<OpenShell, Error>;
    fn forward(
        &self,
        object: &ObjectRef,
        port: u16,
        local_port: Option<u16>,
        control: &Control,
    ) -> Result<(SocketAddr, Stream<ForwardStatus>), Error>;
    fn events(&self, object: &Object, control: &Control) -> Result<Vec<Event>, Error>;
    /// Returns the effect of each change in the same order.
    fn preview(
        &self,
        changes: &[Change],
        control: &Control,
    ) -> Result<Vec<Result<ReviewedChange, Error>>, Error>;
    fn perform(&self, reviewed: &ReviewedChange, control: &Control) -> Result<Vec<Changed>, Error>;
    fn revisions(&self, object: &ObjectRef, control: &Control) -> Result<Vec<Revision>, Error>;
    fn pods_to_drain(&self, node: &str, control: &Control) -> Result<DrainPlan, Error>;
    /// Returns the answer to the eviction of each pod in the same order.
    fn check_evictions(&self, plan: &DrainPlan, control: &Control) -> Result<Vec<Check>, Error>;
    fn drain(
        &self,
        plan: &DrainPlan,
        options: &DrainOptions,
        control: &Control,
        report: &mut dyn FnMut(DrainProgress),
    ) -> Result<(), Error>;
    fn permissions(&self, namespace: &str, control: &Control) -> Result<Permissions, Error>;
    fn is_allowed(
        &self,
        namespace: Option<&str>,
        action: &Action,
        control: &Control,
    ) -> Result<bool, Error>;
    fn measure_nodes(&self, control: &Control) -> Result<Vec<Measurement>, Error>;
    fn measure_pods(&self, query: &Query, control: &Control) -> Result<Vec<Measurement>, Error>;
    fn releases(&self, namespaces: &Namespaces, control: &Control) -> Result<Releases, Error>;
    fn release_history(&self, release: &Release, control: &Control) -> Result<Vec<Release>, Error>;
    fn release_content(
        &self,
        release: &Release,
        control: &Control,
    ) -> Result<ReleaseContent, Error>;
    fn has_helm(&self) -> bool;
    /// `accepted_end` is the end of the sign-in that the user accepted after
    /// [`Error::SignInEnds`].
    fn roll_back_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error>;
    fn uninstall_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error>;
    fn preview_upgrade(
        &self,
        upgrade: &ReleaseUpgrade,
        control: &Control,
    ) -> Result<ReviewedUpgrade, Error>;
    fn upgrade_release(
        &self,
        reviewed: &ReviewedUpgrade,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error>;
}

/// Finds the clusters with the settings of the login shell.
#[derive(Debug)]
pub struct Terminal {
    environment: std::sync::OnceLock<ShellEnvironment>,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Terminal {
    pub const fn new() -> Self {
        Self {
            environment: std::sync::OnceLock::new(),
        }
    }

    /// The first call runs the login shell, which can take some seconds.
    fn environment(&self) -> &ShellEnvironment {
        self.environment.get_or_init(ShellEnvironment::read)
    }
}

impl Engine for Terminal {
    fn contexts(&self, added: &[PathBuf]) -> Vec<ContextGroup> {
        let added = added.iter().map(KubeconfigSource::file);
        [KubeconfigSource::of_terminal(self.environment())]
            .into_iter()
            .chain(added)
            .map(|source| ContextGroup {
                files: source.paths().to_vec(),
                contexts: source.contexts(),
            })
            .collect()
    }

    fn connect(
        &self,
        context: &Context,
        is_protected: bool,
        control: &Control,
    ) -> Result<Arc<dyn Api>, Error> {
        let cluster = Cluster::connect(context, self.environment(), is_protected, control)?;
        Ok(Arc::new(cluster))
    }
}

impl Keyboard for Shell {
    fn write(&self, bytes: Vec<u8>) {
        self.write(bytes);
    }

    fn resize(&self, size: WindowSize) {
        self.resize(size);
    }
}

impl Api for Cluster {
    fn set_protected(&self, is_protected: bool) {
        self.set_protected(is_protected);
    }

    fn allow_changes_until(&self, end: Timestamp) {
        self.allow_changes_until(end);
    }

    fn reconnect(&self) {
        self.reconnect();
    }

    fn version(&self, control: &Control) -> Result<ClusterVersion, Error> {
        self.version(control)
    }

    fn resources(&self, control: &Control) -> Result<Vec<Resource>, Error> {
        self.resources(control)
    }

    fn watch_table(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Row>> {
        self.watch_table(resource, query).boxed()
    }

    fn watch_objects(&self, resource: &ResourceType, query: &Query) -> Stream<Update<Object>> {
        self.watch_objects(resource, query).boxed()
    }

    fn objects(
        &self,
        resource: &ResourceType,
        query: &Query,
        control: &Control,
    ) -> Result<Vec<Object>, Error> {
        self.objects(resource, query, control)
    }

    fn object(&self, reference: &ObjectRef, control: &Control) -> Result<Object, Error> {
        self.object(reference, control)
    }

    fn logs(&self, object: &ObjectRef, query: &LogQuery) -> Stream<LogUpdate> {
        self.logs(object, query).boxed()
    }

    fn shell(
        &self,
        pod: &ObjectRef,
        options: &ShellOptions,
        control: &Control,
    ) -> Result<OpenShell, Error> {
        let (shell, events) = self.shell(pod, options, control)?;
        Ok((Box::new(shell), events.boxed()))
    }

    fn debug_shell(
        &self,
        pod: &ObjectRef,
        options: &DebugOptions,
        control: &Control,
    ) -> Result<OpenShell, Error> {
        let (shell, events) = self.debug_shell(pod, options, control)?;
        Ok((Box::new(shell), events.boxed()))
    }

    fn forward(
        &self,
        object: &ObjectRef,
        port: u16,
        local_port: Option<u16>,
        control: &Control,
    ) -> Result<(SocketAddr, Stream<ForwardStatus>), Error> {
        let (address, status) = self.forward(object, port, local_port, control)?;
        Ok((address, status.boxed()))
    }

    fn events(&self, object: &Object, control: &Control) -> Result<Vec<Event>, Error> {
        self.events(object, control)
    }

    fn preview(
        &self,
        changes: &[Change],
        control: &Control,
    ) -> Result<Vec<Result<ReviewedChange, Error>>, Error> {
        self.preview_all(changes, control)
    }

    fn perform(&self, reviewed: &ReviewedChange, control: &Control) -> Result<Vec<Changed>, Error> {
        self.perform(reviewed, control)
    }

    fn revisions(&self, object: &ObjectRef, control: &Control) -> Result<Vec<Revision>, Error> {
        self.revisions(object, control)
    }

    fn pods_to_drain(&self, node: &str, control: &Control) -> Result<DrainPlan, Error> {
        self.pods_to_drain(node, control)
    }

    fn check_evictions(&self, plan: &DrainPlan, control: &Control) -> Result<Vec<Check>, Error> {
        self.check_evictions(plan, control)
    }

    fn drain(
        &self,
        plan: &DrainPlan,
        options: &DrainOptions,
        control: &Control,
        report: &mut dyn FnMut(DrainProgress),
    ) -> Result<(), Error> {
        self.drain(plan, options, control, report)
    }

    fn permissions(&self, namespace: &str, control: &Control) -> Result<Permissions, Error> {
        self.permissions(namespace, control)
    }

    fn is_allowed(
        &self,
        namespace: Option<&str>,
        action: &Action,
        control: &Control,
    ) -> Result<bool, Error> {
        self.is_allowed(namespace, action, control)
    }

    fn measure_nodes(&self, control: &Control) -> Result<Vec<Measurement>, Error> {
        self.measure_nodes(control)
    }

    fn measure_pods(&self, query: &Query, control: &Control) -> Result<Vec<Measurement>, Error> {
        self.measure_pods(query, control)
    }

    fn releases(&self, namespaces: &Namespaces, control: &Control) -> Result<Releases, Error> {
        self.releases(namespaces, control)
    }

    fn release_history(&self, release: &Release, control: &Control) -> Result<Vec<Release>, Error> {
        self.release_history(release, control)
    }

    fn release_content(
        &self,
        release: &Release,
        control: &Control,
    ) -> Result<ReleaseContent, Error> {
        self.release_content(release, control)
    }

    fn has_helm(&self) -> bool {
        self.has_helm()
    }

    fn roll_back_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.roll_back_release(release, accepted_end, control)
    }

    fn uninstall_release(
        &self,
        release: &Release,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.uninstall_release(release, accepted_end, control)
    }

    fn preview_upgrade(
        &self,
        upgrade: &ReleaseUpgrade,
        control: &Control,
    ) -> Result<ReviewedUpgrade, Error> {
        self.preview_upgrade(upgrade, control)
    }

    fn upgrade_release(
        &self,
        reviewed: &ReviewedUpgrade,
        accepted_end: Option<Timestamp>,
        control: &Control,
    ) -> Result<(), Error> {
        self.upgrade_release(reviewed, accepted_end, control)
    }
}
