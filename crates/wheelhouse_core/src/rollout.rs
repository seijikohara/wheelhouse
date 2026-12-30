//! Reads and restores the old revisions of deployments, stateful sets, and daemon
//! sets.

use jiff::Timestamp;
use serde_json::{Value, json};

use crate::{
    Error,
    connection::Connection,
    error::missing,
    object::Object,
    pods::label_selector,
    request::PatchKind,
    resource::{ObjectRef, ResourceType},
    watch::{Objects, Query, list},
};

/// The types with a history.
pub(crate) const KINDS: [&str; 3] = ["Deployment", "StatefulSet", "DaemonSet"];
/// The number of a revision on a deployment and on its replica sets.
pub(crate) const REVISION: &str = "deployment.kubernetes.io/revision";
/// The explanation that the user gave for a revision.
const CHANGE_CAUSE: &str = "kubernetes.io/change-cause";
/// The label that the deployment controller adds to a template.
const TEMPLATE_HASH: &str = "pod-template-hash";

/// An old or current state of a deployment, a stateful set, or a daemon set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// The number. The newest revision has the highest number.
    pub number: u64,
    /// The time of the first use.
    pub created_at: Option<Timestamp>,
    /// The images of the containers.
    pub images: Vec<String>,
    /// The explanation in the annotation `kubernetes.io/change-cause`.
    pub change_cause: Option<String>,
    /// Whether the object uses the revision now.
    pub is_current: bool,
    /// The description of the pods.
    pub template: Object,
    /// The change that restores the revision.
    pub(crate) patch: Value,
}

/// Reads the revisions of an object. The newest one is first.
pub(crate) async fn revisions(
    connection: &Connection,
    reference: &ObjectRef,
    object: &Object,
) -> Result<Vec<Revision>, Error> {
    let resource = match reference.resource.kind.as_str() {
        _ if reference.resource.group != "apps" => None,
        "Deployment" => Some(ResourceType::replica_sets()),
        "StatefulSet" | "DaemonSet" => Some(ResourceType::controller_revisions()),
        _ => None,
    }
    .ok_or_else(|| Error::NotPossible(format!("A {} has no history", reference.resource.kind)))?;
    let labels = label_selector(&object.json()["spec"]["selector"])
        .ok_or_else(|| missing(object.json(), "a selector"))?;
    let query = Query::namespace(object.namespace().unwrap_or_default()).with_labels(labels);
    let format = Objects::of(&resource);
    let candidates = list(connection, &format, &resource, &query).await?;
    let is_deployment = reference.resource.kind == "Deployment";
    let mut revisions: Vec<Revision> = candidates
        .iter()
        .filter(|candidate| {
            candidate
                .owners()
                .iter()
                .any(|owner| owner.uid == object.uid())
        })
        .filter_map(|candidate| match is_deployment {
            true => read_replica_set(candidate),
            false => read_controller_revision(candidate),
        })
        .collect();
    revisions.sort_by_key(|revision| std::cmp::Reverse(revision.number));
    if let Some(newest) = revisions.first_mut() {
        newest.is_current = true;
    }
    Ok(revisions)
}

fn read_replica_set(replica_set: &Object) -> Option<Revision> {
    let json = replica_set.json();
    let annotations = &json["metadata"]["annotations"];
    let mut template = json["spec"]["template"].clone();
    if let Some(labels) = template["metadata"]["labels"].as_object_mut() {
        labels.remove(TEMPLATE_HASH);
    }
    let change_cause = annotations[CHANGE_CAUSE].as_str().map(str::to_owned);
    let mut patch = vec![json!({"op": "replace", "path": "/spec/template", "value": template})];
    if let Some(change_cause) = &change_cause {
        let path = format!("/metadata/annotations/{}", CHANGE_CAUSE.replace('/', "~1"));
        patch.push(json!({"op": "add", "path": path, "value": change_cause}));
    }
    Some(Revision {
        number: annotations[REVISION].as_str()?.parse().ok()?,
        created_at: replica_set.created_at(),
        images: images(&template),
        change_cause,
        is_current: false,
        template: pod_template(template)?,
        patch: patch.into(),
    })
}

fn read_controller_revision(revision: &Object) -> Option<Revision> {
    let json = revision.json();
    let mut template = json["data"]["spec"]["template"].clone();
    template.as_object_mut()?.remove("$patch");
    Some(Revision {
        number: json["revision"].as_u64()?,
        created_at: revision.created_at(),
        images: images(&template),
        change_cause: json["metadata"]["annotations"][CHANGE_CAUSE]
            .as_str()
            .map(str::to_owned),
        is_current: false,
        template: pod_template(template)?,
        patch: json["data"].clone(),
    })
}

fn images(template: &Value) -> Vec<String> {
    let containers = template["spec"]["containers"].as_array();
    let images = containers
        .into_iter()
        .flatten()
        .filter_map(|container| container["image"].as_str());
    images.map(str::to_owned).collect()
}

/// Gives a template the form of an object, so that the app can show it as YAML.
fn pod_template(template: Value) -> Option<Object> {
    let mut object = template;
    object["apiVersion"] = "v1".into();
    object["kind"] = "PodTemplateSpec".into();
    Object::new(object).ok()
}

/// Returns the change that restores a revision.
pub(crate) async fn undo_patch(
    connection: &Connection,
    reference: &ObjectRef,
    object: &Object,
    number: u64,
) -> Result<(PatchKind, Value), Error> {
    let revisions = revisions(connection, reference, object).await?;
    check_not_paused(object)?;
    let revision = revisions
        .into_iter()
        .find(|revision| revision.number == number)
        .ok_or_else(|| {
            Error::NotFound(format!(
                "The revision {number} no longer exists. Reload the history"
            ))
        })?;
    if revision.is_current {
        return Err(Error::NotPossible(format!(
            "The revision {number} is the current one"
        )));
    }
    let kind = match revision.patch {
        Value::Array(_) => PatchKind::Json,
        // The API server stores the old states of these types as a strategic patch.
        _ => PatchKind::Strategic,
    };
    Ok((kind, revision.patch))
}

/// Fails if a deployment is paused, because it would not replace its pods.
pub(crate) fn check_not_paused(object: &Object) -> Result<(), Error> {
    if object.json()["spec"]["paused"] == true {
        return Err(Error::NotPossible(format!(
            "The deployment {:?} is paused. Set `spec.paused` to false first",
            object.name()
        )));
    }
    Ok(())
}
