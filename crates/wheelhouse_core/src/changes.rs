//! Changes the objects of a cluster.

use std::{collections::HashSet, sync::OnceLock, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use jiff::Timestamp;
use serde_json::{Map, Value, json};

use crate::{
    Error, FieldConflict,
    check::{Check, Deletion, check_deletions},
    connection::Connection,
    discovery::discover,
    error::missing,
    object::{Content, Object},
    owners::{Notice, resolve_owners},
    request::{Call, FIELD_MANAGER, PatchKind},
    resource::{ObjectRef, Resource, ResourceType, find_type, split_api_version},
    rollout,
};

/// The annotation that `kubectl rollout restart` sets.
const RESTARTED_AT: &str = "kubectl.kubernetes.io/restartedAt";
/// The annotation of a job that a person started.
const INSTANTIATE: &str = "cronjob.kubernetes.io/instantiate";
/// The labels that the job controller adds to the pods of a job.
pub(crate) const JOB_LABELS: [&str; 4] = [
    "controller-uid",
    "job-name",
    "batch.kubernetes.io/controller-uid",
    "batch.kubernetes.io/job-name",
];
/// The number of attempts if other programs change the same object.
const ATTEMPTS: u32 = 5;
/// The pause before the second attempt. Each later pause takes twice the time. The
/// controllers change the state of an object several times within a moment.
const FIRST_PAUSE: Duration = Duration::from_millis(50);
/// The number of objects or changes that a preview reads at the same time.
const PARALLEL_PREVIEWS: usize = 8;
/// The kind of a custom type definition.
const DEFINITION: &str = "CustomResourceDefinition";
/// The time until the API server knows a new custom type.
const DEFINITION_CHECKS: u32 = 20;
const DEFINITION_CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// A change of the cluster. [`Cluster::preview`](crate::Cluster::preview) shows its
/// effect, and returns the [`ReviewedChange`] that
/// [`Cluster::perform`](crate::Cluster::perform) runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Creates or changes the objects of a manifest. See
    /// [`Object::parse_manifest`].
    Apply {
        /// The objects.
        objects: Vec<Object>,
        /// Whether to take over the fields that other programs manage. Otherwise,
        /// such a field is a conflict.
        is_forced: bool,
        /// Whether the objects take the place of deleted ones. The change then waits
        /// for the end of a deletion, and has no references to owners that do not
        /// exist. See [`ReviewedChange::notices`].
        replaces_deleted: bool,
    },
    /// Changes an object as the user edited it. Only the edited fields change. If
    /// another program changed the same fields, the result is a conflict.
    Edit {
        /// The object.
        object: ObjectRef,
        /// The content before the edit.
        original: Object,
        /// The content after the edit.
        edited: Object,
    },
    /// Deletes an object.
    Delete {
        /// The object.
        object: ObjectRef,
        /// The treatment of the objects that belong to it.
        propagation: Propagation,
        /// The time that the programs have for their end, in seconds. `None` selects
        /// the time of the object. Zero ends them at once.
        grace_seconds: Option<u32>,
    },
    /// Replaces the pods of a deployment, a stateful set, or a daemon set one after
    /// another.
    Restart(ObjectRef),
    /// Returns a deployment, a stateful set, or a daemon set to an old revision.
    Undo {
        /// The object.
        object: ObjectRef,
        /// The number of the revision.
        revision: u64,
    },
    /// Sets the number of pods.
    Scale {
        /// The object. Its type must have the subresource `scale`.
        object: ObjectRef,
        /// The number of pods.
        replicas: u32,
    },
    /// Allows or forbids new pods on a node.
    SetSchedulable {
        /// The name of the node.
        node: String,
        /// Whether the node accepts new pods.
        is_schedulable: bool,
    },
    /// Pauses or continues a cron job or a job.
    SetSuspended {
        /// The object.
        object: ObjectRef,
        /// Whether the object is paused.
        is_suspended: bool,
    },
    /// Starts a job of a cron job now.
    Trigger(ObjectRef),
    /// Starts a copy of a job. The original job stays.
    Rerun(ObjectRef),
    /// Sets one value of a config map or a secret.
    SetKey {
        /// The object.
        object: ObjectRef,
        /// The name of the value.
        key: String,
        /// The value.
        value: Content,
    },
    /// Removes one value of a config map or a secret.
    RemoveKey {
        /// The object.
        object: ObjectRef,
        /// The name of the value.
        key: String,
    },
}

/// The treatment of the objects that belong to a deleted object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Propagation {
    /// The cluster deletes them after the object.
    #[default]
    Background,
    /// The cluster deletes them before the object.
    Foreground,
    /// They stay without an owner.
    Orphan,
}

impl Propagation {
    fn policy(self) -> &'static str {
        match self {
            Self::Background => "Background",
            Self::Foreground => "Foreground",
            Self::Orphan => "Orphan",
        }
    }
}

/// The effect of a change on one object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The object. A preview of a new job has no complete name.
    pub object: ObjectRef,
    /// The content before the change. `None` means that the object is new.
    pub before: Option<Object>,
    /// The content after the change. `None` means that the object is deleted.
    pub after: Option<Object>,
}

/// A change together with the objects that the user saw in its preview.
/// [`Cluster::perform`](crate::Cluster::perform) refuses to change other objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewedChange {
    change: Change,
    /// The objects at the time of the preview, in the order of the change. `None`
    /// means that the object did not exist.
    seen: Vec<Option<Object>>,
    effect: Vec<Changed>,
    pub(crate) check: Check,
    pub(crate) notices: Vec<Notice>,
}

impl ReviewedChange {
    pub(crate) fn new(change: Change, seen: Vec<Option<Object>>, effect: Vec<Changed>) -> Self {
        Self {
            change,
            seen,
            effect,
            check: Check::Accepted,
            notices: Vec::new(),
        }
    }

    /// Returns what the user must know before the change.
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// Returns the change. The objects of [`Change::Apply`] can have fewer owners than
    /// the ones of the preview.
    pub fn change(&self) -> &Change {
        &self.change
    }

    /// Returns the effect that the API server expects.
    pub fn effect(&self) -> &[Changed] {
        &self.effect
    }

    /// Returns whether the API server accepts the change. Only a deletion has another
    /// answer than [`Check::Accepted`], because the preview of each other change fails.
    pub fn check(&self) -> &Check {
        &self.check
    }
}

/// Shows the effect of each change, and changes nothing. The checks of the deletions
/// follow after the other requests, because they have a common limit of time.
pub(crate) async fn preview(
    connection: &Connection,
    default_namespace: &str,
    changes: &[Change],
) -> Vec<Result<ReviewedChange, Error>> {
    // Without a connection, each other request would wait for the same error.
    let outage = OnceLock::new();
    let mut reviewed: Vec<_> = stream::iter(changes)
        .map(async |change| {
            if let Some(error) = outage.get() {
                return Err(Error::clone(error));
            }
            let result = preview_one(connection, default_namespace, change).await;
            if let Err(error) = &result
                && error.is_temporary()
            {
                // The first error stays.
                let _ = outage.set(error.clone());
            }
            result
        })
        .buffered(PARALLEL_PREVIEWS)
        .collect()
        .await;
    let (positions, deletions): (Vec<usize>, Vec<Deletion<'_>>) = changes
        .iter()
        .zip(&reviewed)
        .enumerate()
        .filter_map(|(position, (change, reviewed))| {
            let before = reviewed.as_ref().ok()?.seen.first()?.as_ref()?;
            Some((position, deletion(change, before)?))
        })
        .unzip();
    let answers = check_deletions(connection, &deletions).await;
    for (position, answer) in positions.into_iter().zip(answers) {
        match answer {
            // The object can disappear after the first look.
            Check::Refused(error @ Error::NotFound(_)) => reviewed[position] = Err(error),
            answer => {
                if let Ok(reviewed) = &mut reviewed[position] {
                    reviewed.check = answer;
                }
            }
        }
    }
    reviewed
}

async fn preview_one(
    connection: &Connection,
    default_namespace: &str,
    change: &Change,
) -> Result<ReviewedChange, Error> {
    let mut change = change.clone();
    let mut notices = Vec::new();
    if let Change::Apply {
        objects,
        replaces_deleted: true,
        ..
    } = &mut change
    {
        (*objects, notices) = resolve_owners(connection, objects, default_namespace).await?;
    }
    let outcomes = run(connection, default_namespace, &change, None).await?;
    if matches!(change, Change::Apply { .. }) {
        let ending = outcomes.iter().filter(|outcome| {
            let before = outcome.changed.before.as_ref();
            before.is_some_and(Object::is_ending)
        });
        notices.extend(ending.map(|outcome| Notice::Ending(outcome.changed.object.clone())));
    }
    let outcomes = outcomes.into_iter();
    let (seen, effect) = outcomes
        .map(|outcome| (outcome.seen, outcome.changed))
        .unzip();
    let reviewed = ReviewedChange::new(change, seen, effect);
    Ok(ReviewedChange {
        notices,
        ..reviewed
    })
}

/// Returns the deletion of an object that the app read. Returns `None` for another
/// change.
fn deletion<'a>(change: &'a Change, before: &Object) -> Option<Deletion<'a>> {
    let Change::Delete {
        object,
        propagation,
        grace_seconds,
    } = change
    else {
        return None;
    };
    let mut options = json!({
        "apiVersion": "v1",
        "kind": "DeleteOptions",
        "propagationPolicy": propagation.policy(),
        // Another object can take the name before the deletion.
        "preconditions": {"uid": before.uid()},
    });
    if let Some(seconds) = grace_seconds {
        options["gracePeriodSeconds"] = (*seconds).into();
    }
    Some(Deletion { object, options })
}

/// Runs a change. The function fails if an object is not the one that the user saw.
pub(crate) async fn perform(
    connection: &Connection,
    default_namespace: &str,
    reviewed: &ReviewedChange,
) -> Result<Vec<Changed>, Error> {
    let seen = Some(&*reviewed.seen);
    let outcomes = run(connection, default_namespace, &reviewed.change, seen).await?;
    Ok(outcomes
        .into_iter()
        .map(|outcome| outcome.changed)
        .collect())
}

/// The effect of a change on one object, with the object that decided the effect.
struct Outcome {
    seen: Option<Object>,
    changed: Changed,
}

impl From<Changed> for Outcome {
    fn from(changed: Changed) -> Self {
        Self {
            seen: changed.before.clone(),
            changed,
        }
    }
}

/// The part of an object that must be the same as in the preview.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Same {
    /// The identifier. The change does not depend on the content.
    Object,
    /// The identifier and the content.
    Content,
}

async fn run(
    connection: &Connection,
    default_namespace: &str,
    change: &Change,
    seen: Option<&[Option<Object>]>,
) -> Result<Vec<Outcome>, Error> {
    let changer = Changer { connection, seen };
    let outcome = match change {
        Change::Apply {
            objects,
            is_forced,
            replaces_deleted,
        } => {
            let options = (*is_forced, *replaces_deleted);
            return changer.apply(objects, options, default_namespace).await;
        }
        Change::Edit {
            object,
            original,
            edited,
        } => changer.edit(object, original, edited).await,
        Change::Delete { object, .. } => changer.delete(change, object).await,
        Change::Restart(object) => changer.restart(object).await,
        Change::Undo { object, revision } => {
            let patch = async |before: &Object| {
                let patch = rollout::undo_patch(connection, object, before, *revision).await?;
                Ok(Some(patch))
            };
            changer
                .patch(object, object.path(), Same::Content, patch)
                .await
        }
        Change::Scale { object, replicas } => {
            // Every type that can scale has the same form at this path.
            let path = object.subresource("scale");
            let patch = json!({"spec": {"replicas": replicas}});
            changer.merge(object, path, Same::Content, &patch).await
        }
        Change::SetSchedulable {
            node,
            is_schedulable,
        } => {
            // The API server removes the field for null, as `kubectl uncordon` does.
            let value = if *is_schedulable {
                Value::Null
            } else {
                true.into()
            };
            let node = ObjectRef::new(ResourceType::nodes(), None, node);
            let patch = json!({"spec": {"unschedulable": value}});
            changer
                .merge(&node, node.path(), Same::Object, &patch)
                .await
        }
        Change::SetSuspended {
            object,
            is_suspended,
        } => {
            require(object, "batch", &["CronJob", "Job"], "pause")?;
            let patch = json!({"spec": {"suspend": is_suspended}});
            changer
                .merge(object, object.path(), Same::Object, &patch)
                .await
        }
        Change::Trigger(object) => {
            require(object, "batch", &["CronJob"], "start")?;
            changer.create_from(object, job_of).await
        }
        Change::Rerun(object) => {
            require(object, "batch", &["Job"], "repeat")?;
            changer.create_from(object, copy_of).await
        }
        Change::SetKey { object, key, value } => {
            let patch = key_patch(object, key, Some(value))?;
            changer
                .merge(object, object.path(), Same::Content, &patch)
                .await
        }
        Change::RemoveKey { object, key } => {
            let patch = key_patch(object, key, None)?;
            changer
                .merge(object, object.path(), Same::Content, &patch)
                .await
        }
    };
    outcome.map(|outcome| vec![outcome])
}

/// Fails if an action does not fit the type of an object.
fn require(object: &ObjectRef, group: &str, kinds: &[&str], action: &str) -> Result<(), Error> {
    let resource = &object.resource;
    if resource.group == group && kinds.contains(&resource.kind.as_str()) {
        return Ok(());
    }
    Err(Error::NotPossible(format!(
        "Kubernetes cannot {action} a {}",
        resource.kind
    )))
}

struct Changer<'a> {
    connection: &'a Connection,
    /// The objects that the user saw. `None` means that the change is a preview.
    seen: Option<&'a [Option<Object>]>,
}

impl Changer<'_> {
    /// Sends a change, and returns the new content.
    async fn send(&self, call: Call) -> Result<Object, Error> {
        let call = call.dry_run(self.seen.is_none());
        Object::new(self.connection.value(&call).await?)
    }

    /// Fails if the object at a position of the change is not the one that the user
    /// saw.
    fn compare(
        &self,
        index: usize,
        object: &ObjectRef,
        current: Option<&Object>,
        same: Same,
    ) -> Result<(), Error> {
        let Some(seen) = self.seen else {
            return Ok(());
        };
        let seen = seen.get(index).and_then(Option::as_ref);
        compare(object, seen, current, same)
    }

    /// Reads the only object of a change.
    async fn read(&self, object: &ObjectRef, path: &str, same: Same) -> Result<Object, Error> {
        let current = Object::new(self.connection.value(&Call::get(path)).await?)?;
        self.compare(0, object, Some(&current), same)?;
        Ok(current)
    }

    /// Changes an object. `patch` creates the change for the present content, and
    /// returns `None` if nothing changes.
    async fn patch(
        &self,
        object: &ObjectRef,
        path: String,
        same: Same,
        patch: impl AsyncFn(&Object) -> Result<Option<(PatchKind, Value)>, Error>,
    ) -> Result<Outcome, Error> {
        repeat(async || {
            let before = self.read(object, &path, same).await?;
            let after = match patch(&before).await? {
                None => before.clone(),
                Some((kind, patch)) => {
                    let call = Call::patch(&*path, kind, &tie(patch, &before, same));
                    let result = self.send(call).await;
                    if let Err(Error::Invalid(_)) = result {
                        // Another object can take the name after the first look. Its
                        // identifier makes the patch invalid.
                        self.read(object, &path, same).await?;
                    }
                    result?
                }
            };
            Ok(Outcome::from(Changed {
                object: object.clone(),
                before: Some(before),
                after: Some(after),
            }))
        })
        .await
    }

    async fn merge(
        &self,
        object: &ObjectRef,
        path: String,
        same: Same,
        patch: &Value,
    ) -> Result<Outcome, Error> {
        let patch = async |_: &Object| Ok(Some((PatchKind::Merge, patch.clone())));
        self.patch(object, path, same, patch).await
    }

    /// Creates a job that `job` derives from an object.
    async fn create_from(
        &self,
        source: &ObjectRef,
        job: fn(&Object) -> Result<Object, Error>,
    ) -> Result<Outcome, Error> {
        let source = self.read(source, &source.path(), Same::Object).await?;
        let job = job(&source)?;
        let path = ResourceType::jobs().path(job.namespace());
        let call = Call::post(path, job.json()).query("fieldManager", FIELD_MANAGER);
        let after = self.send(call).await?;
        Ok(Outcome {
            seen: Some(source),
            changed: Changed {
                object: ObjectRef::new(ResourceType::jobs(), after.namespace(), after.name()),
                before: None,
                after: Some(after),
            },
        })
    }

    /// Creates or changes the objects of a manifest. `options` are the ones of
    /// [`Change::Apply`].
    async fn apply(
        &self,
        objects: &[Object],
        options: (bool, bool),
        default_namespace: &str,
    ) -> Result<Vec<Outcome>, Error> {
        let mut resources = discover(self.connection).await?;
        check_unique(&resources, objects, default_namespace)?;
        let apply = async |resources: &[Resource], index: usize, object: &Object| {
            let reference = reference_of(resources, object, default_namespace)?;
            self.apply_one(index, &reference, object, options).await
        };
        if self.seen.is_none() {
            let resources = &resources;
            return stream::iter(objects.iter().enumerate())
                .map(|(index, object)| apply(resources, index, object))
                .buffered(PARALLEL_PREVIEWS)
                .try_collect()
                .await;
        }
        let mut changed = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            let has_definition = objects[..index]
                .iter()
                .any(|object| object.kind() == DEFINITION);
            let result = async {
                if has_definition {
                    self.wait_for_type(&mut resources, object).await?;
                }
                apply(&resources, index, object).await
            };
            match result.await {
                Ok(object) => changed.push(object),
                Err(error) if index == 0 => return Err(error),
                Err(error) => {
                    return Err(Error::Partial {
                        done: index,
                        total: objects.len(),
                        error: Box::new(error),
                    });
                }
            }
        }
        Ok(changed)
    }

    /// Waits for a type that the same manifest defines.
    async fn wait_for_type(
        &self,
        resources: &mut Vec<Resource>,
        object: &Object,
    ) -> Result<(), Error> {
        for _ in 0..DEFINITION_CHECKS {
            if find_type(resources, object.api_version(), object.kind()).is_ok() {
                break;
            }
            tokio::time::sleep(DEFINITION_CHECK_INTERVAL).await;
            *resources = discover(self.connection).await?;
        }
        Ok(())
    }

    async fn apply_one(
        &self,
        index: usize,
        reference: &ObjectRef,
        object: &Object,
        (is_forced, replaces_deleted): (bool, bool),
    ) -> Result<Outcome, Error> {
        repeat(async || {
            let before = match self.connection.object(reference).await {
                Ok(object) => Some(object),
                Err(Error::NotFound(_)) => None,
                Err(error) => return Err(error),
            };
            self.compare(index, reference, before.as_ref(), Same::Content)?;
            // The new content would disappear together with the old object.
            if replaces_deleted && before.as_ref().is_some_and(Object::is_ending) {
                return Err(Error::NotPossible(format!(
                    "The cluster still deletes the {} {:?}. Wait until it disappears, and \
                     review the change again",
                    object.kind(),
                    object.name()
                )));
            }
            let patch = object.json().clone();
            let patch = match &before {
                Some(before) => tie(patch, before, Same::Content),
                None => patch,
            };
            let call = Call::patch(reference.path(), PatchKind::Apply, &patch)
                .query("force", is_forced.to_string());
            let after = self.send(call).await?;
            Ok(Outcome::from(Changed {
                object: reference.clone(),
                before,
                after: Some(after),
            }))
        })
        .await
    }

    async fn edit(
        &self,
        reference: &ObjectRef,
        original: &Object,
        edited: &Object,
    ) -> Result<Outcome, Error> {
        let identity = |object: &Object| {
            let kind = object.kind().to_owned();
            (object.key().clone(), kind, object.api_version().to_owned())
        };
        if identity(original) != identity(edited) || *original.key() != reference.key {
            return Err(Error::NotPossible(
                "An edit cannot change the type, the name, or the namespace. \
                 Apply the text as a new object"
                    .to_owned(),
            ));
        }
        let patch = async |before: &Object| {
            let Some(patch) = difference(original.json(), edited.json()) else {
                return Ok(None);
            };
            if before.uid() != original.uid() {
                return Err(Error::NotPossible(format!(
                    "Another object has the name {:?} now. Open it again to edit it",
                    reference.name()
                )));
            }
            let mut fields = Vec::new();
            find_conflicts(&patch, original.json(), before.json(), "", &mut fields);
            if !fields.is_empty() {
                return Err(Error::Conflict {
                    message: "Another person or program changed the same fields. \
                              Open the object again to edit it"
                        .to_owned(),
                    fields,
                });
            }
            Ok(Some((PatchKind::Merge, patch)))
        };
        self.patch(reference, reference.path(), Same::Content, patch)
            .await
    }

    /// Deletes an object. A preview only reads the object, and [`preview`] then asks for
    /// the checks.
    async fn delete(&self, change: &Change, object: &ObjectRef) -> Result<Outcome, Error> {
        let path = object.path();
        let before = self.read(object, &path, Same::Object).await?;
        let is_real = self.seen.is_some();
        if let Some(deletion) = deletion(change, &before).filter(|_| is_real) {
            let call = Call::delete(&*path, &deletion.options);
            let result = self.connection.value(&call).await;
            if let Err(Error::Conflict { .. }) = result {
                self.read(object, &path, Same::Object).await?;
            }
            result?;
        }
        Ok(Outcome::from(Changed {
            object: object.clone(),
            before: Some(before),
            after: None,
        }))
    }

    async fn restart(&self, object: &ObjectRef) -> Result<Outcome, Error> {
        require(object, "apps", &rollout::KINDS, "restart")?;
        let time = Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
        let patch = async |before: &Object| {
            rollout::check_not_paused(before)?;
            let patch = json!({"spec": {"template": {"metadata": {
                "annotations": {RESTARTED_AT: time},
            }}}});
            Ok(Some((PatchKind::Merge, patch)))
        };
        self.patch(object, object.path(), Same::Object, patch).await
    }
}

/// Runs a change again if another program changed the object at the same time.
async fn repeat<T>(change: impl AsyncFn() -> Result<T, Error>) -> Result<T, Error> {
    let mut pause = FIRST_PAUSE;
    for _ in 1..ATTEMPTS {
        match change().await {
            // A conflict with fields needs a decision of the user.
            Err(Error::Conflict { fields, .. }) if fields.is_empty() => {}
            result => return result,
        }
        tokio::time::sleep(pause).await;
        pause *= 2;
    }
    change().await
}

/// Fails if an object is not the one that the user saw. `None` means that the object
/// does not exist.
fn compare(
    object: &ObjectRef,
    seen: Option<&Object>,
    current: Option<&Object>,
    same: Same,
) -> Result<(), Error> {
    let (kind, name) = (&object.resource.kind, object.name());
    Err(Error::Outdated(match (seen, current) {
        (Some(seen), Some(current)) if seen.uid() != current.uid() => {
            format!("Another {kind} has the name {name:?} now")
        }
        (Some(seen), Some(current))
            if same == Same::Content && content(seen) != content(current) =>
        {
            format!("The {kind} {name:?} changed after your review")
        }
        (Some(_), None) => format!("The {kind} {name:?} disappeared after your review"),
        (None, Some(_)) => format!("The {kind} {name:?} appeared after your review"),
        _ => return Ok(()),
    }))
}

/// Returns the parts of an object that a review covers. The controllers of the cluster
/// write the state all the time, for example while the pods of a deployment start. A
/// moment after a new template, they also count the revision.
fn content(object: &Object) -> Value {
    let mut content = object.json().clone();
    if let Some(content) = content.as_object_mut() {
        content.remove("status");
    }
    if let Some(metadata) = content["metadata"].as_object_mut() {
        metadata.remove("resourceVersion");
        let annotations = metadata.get_mut("annotations");
        let is_empty = annotations
            .and_then(Value::as_object_mut)
            .is_some_and(|annotations| {
                annotations.remove(rollout::REVISION);
                annotations.is_empty()
            });
        if is_empty {
            metadata.remove("annotations");
        }
    }
    content
}

/// Limits a patch to one object. If the content must be the same, the API server also
/// rejects the patch for another version of the object.
fn tie(mut patch: Value, object: &Object, same: Same) -> Value {
    if let Value::Array(operations) = &mut patch {
        let test = json!({"op": "test", "path": "/metadata/uid", "value": object.uid()});
        operations.insert(0, test);
        if same == Same::Content {
            // The API server reports a conflict for this operation if the version is old. It
            // reports an invalid patch for a failed test.
            let version = object.resource_version();
            let path = "/metadata/resourceVersion";
            operations.push(json!({"op": "replace", "path": path, "value": version}));
        }
        return patch;
    }
    let mut add = |field: &str, value: &str| {
        // A manifest can name the object and its version, too.
        if patch["metadata"][field].is_null() {
            patch["metadata"][field] = value.into();
        }
    };
    add("uid", object.uid());
    if same == Same::Content {
        add("resourceVersion", object.resource_version());
    }
    patch
}

/// Fails if a manifest contains an object twice. The preview compares each text with the
/// present object, so it cannot show the effect of the second text after the first one.
fn check_unique(
    resources: &[Resource],
    objects: &[Object],
    default_namespace: &str,
) -> Result<(), Error> {
    let mut known = HashSet::new();
    for object in objects {
        // The same manifest can define the type.
        let Ok(reference) = reference_of(resources, object, default_namespace) else {
            continue;
        };
        // An object is the same in all versions of its type.
        let ObjectRef { resource, key } = reference;
        if !known.insert((resource.group, resource.plural, key)) {
            return Err(Error::NotPossible(format!(
                "The text contains the {} {:?} more than once. Keep one of them",
                object.kind(),
                object.name()
            )));
        }
    }
    Ok(())
}

/// Finds the place of an object of a manifest.
fn reference_of(
    resources: &[Resource],
    object: &Object,
    default_namespace: &str,
) -> Result<ObjectRef, Error> {
    let found = find_type(resources, object.api_version(), object.kind())?;
    // The API server can serve other versions than the preferred one.
    let resource = ResourceType {
        version: split_api_version(object.api_version()).1.to_owned(),
        ..found.resource.clone()
    };
    let namespace = object.namespace().unwrap_or(default_namespace);
    Ok(ObjectRef::new(resource, Some(namespace), object.name()))
}

/// Describes an edit as a JSON merge patch. Returns `None` if nothing changed.
fn difference(original: &Value, edited: &Value) -> Option<Value> {
    let (Value::Object(old), Value::Object(new)) = (original, edited) else {
        return (original != edited).then(|| edited.clone());
    };
    let mut patch = Map::new();
    for (name, value) in new {
        let change = match old.get(name) {
            Some(old) => difference(old, value),
            None => Some(value.clone()),
        };
        if let Some(change) = change {
            patch.insert(name.clone(), change);
        }
    }
    for name in old.keys().filter(|name| !new.contains_key(*name)) {
        patch.insert(name.clone(), Value::Null);
    }
    (!patch.is_empty()).then_some(Value::Object(patch))
}

/// Finds the fields of a patch that have another value than the user saw.
fn find_conflicts(
    patch: &Value,
    original: &Value,
    current: &Value,
    path: &str,
    conflicts: &mut Vec<FieldConflict>,
) {
    if let (Value::Object(patch), Value::Object(_), Value::Object(_)) = (patch, original, current) {
        for (name, value) in patch {
            let path = format!("{path}.{name}");
            find_conflicts(value, &original[name], &current[name], &path, conflicts);
        }
    } else if current != original && current != patch {
        conflicts.push(FieldConflict {
            field: path.to_owned(),
            manager: None,
        });
    }
}

/// Creates the job that a cron job would start.
fn job_of(cron_job: &Object) -> Result<Object, Error> {
    let template = &cron_job.json()["spec"]["jobTemplate"];
    if !template["spec"].is_object() {
        return Err(missing(cron_job.json(), "a job"));
    }
    let mut annotations = template["metadata"]["annotations"].clone();
    annotations[INSTANTIATE] = "manual".into();
    Object::new(json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            // The API server completes the name.
            "generateName": format!("{}-manual-", cron_job.name()),
            "namespace": cron_job.namespace(),
            "labels": template["metadata"]["labels"],
            "annotations": annotations,
            // The cron job deletes the job together with its other jobs.
            "ownerReferences": [{
                "apiVersion": cron_job.api_version(),
                "kind": cron_job.kind(),
                "name": cron_job.name(),
                "uid": cron_job.uid(),
                "controller": true,
            }],
        },
        "spec": template["spec"],
    }))
}

/// Copies a job without the parts that belong to its first run.
fn copy_of(job: &Object) -> Result<Object, Error> {
    let metadata = &job.json()["metadata"];
    let mut spec = job.json()["spec"].clone();
    let labels = |value: &Value| {
        let mut labels = value["labels"].clone();
        if let Some(labels) = labels.as_object_mut() {
            labels.retain(|name, _| !JOB_LABELS.contains(&name.as_str()));
        }
        labels
    };
    spec["template"]["metadata"]["labels"] = labels(&spec["template"]["metadata"]);
    if let Some(spec) = spec.as_object_mut() {
        // The API server creates a new selector.
        spec.remove("selector");
        spec.remove("manualSelector");
        spec.remove("suspend");
    }
    Object::new(json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "generateName": format!("{}-rerun-", job.name()),
            "namespace": job.namespace(),
            "labels": labels(metadata),
            "annotations": metadata["annotations"],
            "ownerReferences": metadata["ownerReferences"],
        },
        "spec": spec,
    }))
}

/// Describes the change of one value. `None` removes the value.
fn key_patch(object: &ObjectRef, key: &str, value: Option<&Content>) -> Result<Value, Error> {
    let value = value.map(Content::as_bytes);
    if object.resource.is("", "Secret") {
        return Ok(json!({"data": {key: value.map(|value| STANDARD.encode(value))}}));
    }
    require(object, "", &["ConfigMap"], "change single values of")?;
    let text = value.and_then(|value| str::from_utf8(value).ok());
    let binary = value.filter(|_| text.is_none());
    // A key must be in only one of the two fields.
    Ok(json!({
        "data": {key: text},
        "binaryData": {key: binary.map(|value| STANDARD.encode(value))},
    }))
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };

    use super::*;
    use crate::{Control, resource::Section, testing::FakeServer};

    /// The time in which the controllers change an object without a pause.
    const BUSY: Duration = Duration::from_millis(300);

    #[test]
    fn a_change_waits_for_the_end_of_other_changes() {
        let start = Mutex::new(None);
        let server = FakeServer::start(move |request, answer| {
            if request.method == "PATCH" && !request.query.contains("dryRun=All") {
                let start = *start.lock().unwrap().get_or_insert_with(Instant::now);
                if start.elapsed() < BUSY {
                    let status =
                        json!({"kind": "Status", "message": "the object has been modified"});
                    return answer.json(409, &status);
                }
            }
            let object = json!({"apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": "web", "namespace": "shop", "uid": "1", "resourceVersion": "5"}});
            answer.json(200, &object);
        });
        let cluster = server.connect();
        let control = Control::default();
        let scale = Change::Scale {
            object: ObjectRef::new(
                ResourceType::namespaced("apps", "v1", "Deployment", "deployments"),
                Some("shop"),
                "web",
            ),
            replicas: 2,
        };
        let reviewed = cluster.preview(&scale, &control).unwrap();
        cluster.perform(&reviewed, &control).unwrap();
    }

    #[test]
    fn a_patch_names_the_object_and_its_version() {
        let object = Object::new(json!({"apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "uid": "1", "resourceVersion": "5"}}))
        .unwrap();
        let template = json!({"op": "replace", "path": "/spec/template", "value": {}});
        let uid = json!({"op": "test", "path": "/metadata/uid", "value": "1"});
        let version = json!({"op": "replace", "path": "/metadata/resourceVersion", "value": "5"});
        let operations = |same| tie(json!([template]), &object, same);
        assert_eq!(operations(Same::Object), json!([uid, template]));
        assert_eq!(operations(Same::Content), json!([uid, template, version]));
        let merge = |same| tie(json!({"spec": {}}), &object, same)["metadata"].clone();
        assert_eq!(merge(Same::Object), json!({"uid": "1"}));
        assert_eq!(
            merge(Same::Content),
            json!({"uid": "1", "resourceVersion": "5"})
        );
    }

    #[test]
    fn a_review_covers_no_values_of_the_controllers() {
        let web = |change: fn(&mut Value)| {
            let mut json = json!({"apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": "web", "resourceVersion": "1"},
                "spec": {"replicas": 1}});
            change(&mut json);
            content(&Object::new(json).unwrap())
        };
        let seen = web(|_| {});
        let later = web(|json| {
            json["metadata"]["resourceVersion"] = "2".into();
            json["metadata"]["annotations"] = json!({rollout::REVISION: "1"});
            json["status"] = json!({"readyReplicas": 1});
        });
        assert_eq!(seen, later);
        assert_ne!(seen, web(|json| json["spec"]["replicas"] = 2.into()));
        let owner = |json: &mut Value| json["metadata"]["annotations"] = json!({"owner": "a"});
        assert_ne!(seen, web(owner));
    }

    #[test]
    fn a_manifest_contains_each_object_once() {
        let resource = |resource: ResourceType| Resource {
            section: Section::Custom,
            resource,
            short_names: Vec::new(),
            categories: Vec::new(),
            verbs: Vec::new(),
            subresources: Vec::new(),
        };
        let resources = [
            resource(ResourceType::namespaced(
                "apps",
                "v1",
                "Deployment",
                "deployments",
            )),
            resource(ResourceType::namespaced(
                "",
                "v1",
                "ConfigMap",
                "configmaps",
            )),
        ];
        let object = |version: &str, kind: &str, namespace: Option<&str>| {
            Object::new(json!({"apiVersion": version, "kind": kind,
                "metadata": {"name": "web", "namespace": namespace}}))
            .unwrap()
        };
        let check = |objects: &[Object]| check_unique(&resources, objects, "shop");
        let web = object("apps/v1", "Deployment", Some("shop"));
        let others = [
            web.clone(),
            object("v1", "ConfigMap", Some("shop")),
            object("apps/v1", "Deployment", Some("test")),
            object("example.com/v1", "Shop", Some("shop")),
        ];
        assert_eq!(check(&others), Ok(()));
        // The context completes the namespace.
        for same in [web.clone(), object("apps/v1", "Deployment", None)] {
            let error = check(&[web.clone(), others[1].clone(), same]).unwrap_err();
            let text = "The text contains the Deployment \"web\" more than once";
            assert!(error.to_string().starts_with(text), "{error}");
        }
    }

    #[test]
    fn another_object_can_take_the_name_during_the_change() {
        let web = ObjectRef::new(
            ResourceType::namespaced("apps", "v1", "Deployment", "deployments"),
            Some("shop"),
            "web",
        );
        let delete = Change::Delete {
            object: web.clone(),
            propagation: Propagation::default(),
            grace_seconds: None,
        };
        // The API server reports another identifier with these codes.
        for (change, code) in [(delete, 409), (Change::Restart(web), 422)] {
            let is_new = AtomicBool::new(false);
            let server = FakeServer::start(move |request, answer| {
                let object = |uid: &str| {
                    json!({"apiVersion": "apps/v1", "kind": "Deployment",
                           "metadata": {"name": "web", "namespace": "shop", "uid": uid}})
                };
                if request.method == "GET" || request.query.contains("dryRun=All") {
                    let is_new = is_new.load(Ordering::SeqCst);
                    return answer.json(200, &object(if is_new { "new" } else { "old" }));
                }
                let body = String::from_utf8(request.body.clone()).unwrap();
                assert!(body.contains(r#""uid":"old""#), "{body}");
                is_new.store(true, Ordering::SeqCst);
                answer.json(code, &json!({"kind": "Status", "message": "another uid"}));
            });
            let cluster = server.connect();
            let control = Control::default();
            let reviewed = cluster.preview(&change, &control).unwrap();
            let error = cluster.perform(&reviewed, &control).unwrap_err();
            assert!(matches!(error, Error::Outdated(_)), "{change:?}: {error}");
        }
    }

    #[test]
    fn an_edit_contains_only_the_changed_fields() {
        let original = json!({
            "metadata": {"labels": {"a": "1", "b": "2"}, "resourceVersion": "5"},
            "spec": {"replicas": 1, "list": [1, 2], "same": {"x": 1}},
        });
        assert_eq!(difference(&original, &original), None);
        let edited = json!({
            "metadata": {"labels": {"a": "3"}, "resourceVersion": "5"},
            "spec": {"replicas": 1, "list": [1], "same": {"x": 1}, "new": {"y": 1}},
        });
        assert_eq!(
            difference(&original, &edited).unwrap(),
            json!({
                "metadata": {"labels": {"a": "3", "b": null}},
                "spec": {"list": [1], "new": {"y": 1}},
            })
        );
    }

    #[test]
    fn a_conflict_is_a_field_that_changed_twice() {
        let original = json!({"spec": {"replicas": 1, "image": "a", "gone": 1}});
        let patch = json!({"spec": {"replicas": 2, "gone": null}});
        let conflicts = |current: Value| {
            let mut fields = Vec::new();
            find_conflicts(&patch, &original, &current, "", &mut fields);
            let fields = fields.into_iter().map(|conflict| conflict.field);
            let mut fields: Vec<_> = fields.collect();
            // The order depends on the feature `preserve_order` of `serde_json`, which
            // another crate can enable.
            fields.sort();
            fields
        };
        // Another field has no effect, and the same change is no conflict.
        assert!(conflicts(json!({"spec": {"replicas": 1, "image": "b", "gone": 1}})).is_empty());
        assert!(conflicts(json!({"spec": {"replicas": 2, "image": "a"}})).is_empty());
        assert_eq!(
            conflicts(json!({"spec": {"replicas": 3, "image": "a", "gone": 2}})),
            [".spec.gone", ".spec.replicas"]
        );
    }

    #[test]
    fn a_copy_of_a_job_has_no_trace_of_the_first_run() {
        let job = Object::new(json!({
            "apiVersion": "batch/v1", "kind": "Job",
            "metadata": {
                "name": "report", "namespace": "shop", "uid": "1", "resourceVersion": "2",
                "labels": {"app": "report", "job-name": "report"},
            },
            "spec": {
                "selector": {"matchLabels": {"batch.kubernetes.io/controller-uid": "1"}},
                "template": {
                    "metadata": {"labels": {"app": "report", "controller-uid": "1",
                                            "batch.kubernetes.io/job-name": "report"}},
                    "spec": {"restartPolicy": "Never"},
                },
            },
            "status": {"succeeded": 1},
        }))
        .unwrap();
        let copy = copy_of(&job).unwrap();
        assert_eq!(
            copy.json(),
            &json!({
                "apiVersion": "batch/v1", "kind": "Job",
                "metadata": {
                    "generateName": "report-rerun-", "namespace": "shop",
                    "labels": {"app": "report"}, "annotations": null, "ownerReferences": null,
                },
                "spec": {"template": {
                    "metadata": {"labels": {"app": "report"}},
                    "spec": {"restartPolicy": "Never"},
                }},
            })
        );
    }

    #[test]
    fn a_config_map_separates_texts_and_bytes() {
        let config_map = ObjectRef::new(
            ResourceType::namespaced("", "v1", "ConfigMap", "configmaps"),
            Some("shop"),
            "a",
        );
        let patch = |value: Option<&[u8]>| {
            let value = value.map(|value| Content::from(value.to_vec()));
            key_patch(&config_map, "k", value.as_ref()).unwrap()
        };
        assert_eq!(
            patch(Some("é".as_bytes())),
            json!({"data": {"k": "é"}, "binaryData": {"k": null}})
        );
        assert_eq!(
            patch(Some(&[0xff])),
            json!({"data": {"k": null}, "binaryData": {"k": "/w=="}})
        );
        assert_eq!(
            patch(None),
            json!({"data": {"k": null}, "binaryData": {"k": null}})
        );
        let pod = ObjectRef::new(ResourceType::pods(), Some("shop"), "a");
        assert!(key_patch(&pod, "k", None).is_err());
    }

    #[test]
    fn the_debug_output_of_a_change_hides_the_value() {
        let change = Change::SetKey {
            object: ObjectRef::new(ResourceType::secrets(), Some("shop"), "login"),
            key: "password".to_owned(),
            value: Content::from(b"hunter2".to_vec()),
        };
        let text = format!("{change:?}");
        assert!(text.contains("Content(7 bytes)"), "{text}");
        assert!(!text.contains("hunter2") && !text.contains("104"), "{text}");
    }
}
