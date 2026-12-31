//! The effect of a change on invented objects.

use serde_json::{Value, json};
use wheelhouse_core::{Change, Changed, Error, Object, ObjectRef, ResourceType, ReviewedChange};

use super::builders::{merge, minutes_ago};

type Find<'a> = dyn Fn(&ObjectRef) -> Result<Object, Error> + 'a;

/// Returns the short name of a change for the list of calls.
pub fn describe(change: &Change) -> String {
    match change {
        Change::Apply {
            objects,
            replaces_deleted: true,
            ..
        } => format!("create {} objects again", objects.len()),
        Change::Apply { objects, .. } => format!("apply {} objects", objects.len()),
        Change::Edit { object, .. } => format!("edit {}", object.label()),
        Change::Delete { object, .. } => format!("delete {}", object.label()),
        Change::Restart(object) => format!("restart {}", object.label()),
        Change::Undo { object, revision } => format!("undo {} to {revision}", object.label()),
        Change::Scale { object, replicas } => format!("scale {} to {replicas}", object.label()),
        Change::SetSchedulable {
            node,
            is_schedulable,
        } => format!("schedulable {node} {is_schedulable}"),
        Change::SetSuspended {
            object,
            is_suspended,
        } => format!("suspended {} {is_suspended}", object.label()),
        Change::Trigger(object) => format!("trigger {}", object.label()),
        Change::Rerun(object) => format!("rerun {}", object.label()),
        Change::SetKey { object, key, .. } => format!("set {} {key}", object.label()),
        Change::RemoveKey { object, key } => format!("remove {} {key}", object.label()),
    }
}

/// Returns the objects before and after a change.
pub fn apply(change: &Change, find: &Find) -> Result<Vec<Changed>, Error> {
    let patched = |object: &ObjectRef, patch: Value| {
        let before = find(object)?;
        let mut after = before.json().clone();
        merge(&mut after, patch);
        changed(object, Some(before), Some(after))
    };
    match change {
        Change::Apply { objects, .. } => objects
            .iter()
            .map(|object| {
                let resource = super::cluster::resources()
                    .into_iter()
                    .map(|resource| resource.resource)
                    .find(|resource| resource.kind == object.kind())
                    .ok_or_else(|| Error::NotFound(format!("no type {}", object.kind())))?;
                let reference = ObjectRef::new(resource, object.namespace(), object.name());
                let before = find(&reference).ok();
                changed(&reference, before, Some(object.json().clone()))
            })
            .map(|changed| changed.map(|mut changed| changed.remove(0)))
            .collect(),
        Change::Edit {
            object,
            original,
            edited,
        } => {
            let before = find(object)?;
            let mut after = before.json().clone();
            edit(&mut after, original.json(), edited.json());
            changed(object, Some(before), Some(after))
        }
        Change::Delete { object, .. } => changed(object, Some(find(object)?), None),
        Change::Restart(object) => patched(
            object,
            json!({"spec": {"template": {"metadata": {"annotations": {
                "kubectl.kubernetes.io/restartedAt": minutes_ago(0),
            }}}}}),
        ),
        Change::Undo { object, revision } => {
            let before = find(object)?;
            let mut after = before.json().clone();
            let image = &mut after["spec"]["template"]["spec"]["containers"][0]["image"];
            let name = image.as_str().unwrap_or_default().to_owned();
            let name = name
                .rsplit_once(':')
                .map_or(name.as_str(), |(name, _)| name);
            let tag = if *revision == 1 { "2.7.1" } else { "2.7.4" };
            *image = format!("{name}:{tag}").into();
            changed(object, Some(before), Some(after))
        }
        Change::Scale { object, replicas } => {
            patched(object, json!({"spec": {"replicas": replicas}}))
        }
        Change::SetSchedulable {
            node,
            is_schedulable,
        } => patched(
            &ObjectRef::new(ResourceType::nodes(), None, node),
            json!({"spec": {"unschedulable": !is_schedulable}}),
        ),
        Change::SetSuspended {
            object,
            is_suspended,
        } => patched(object, json!({"spec": {"suspend": is_suspended}})),
        Change::Trigger(object) | Change::Rerun(object) => {
            let before = find(object)?;
            let name = format!("{}-manual", before.name());
            let job = json!({
                "apiVersion": "batch/v1",
                "kind": "Job",
                "metadata": {
                    "name": name,
                    "namespace": before.namespace(),
                    "uid": format!("Job/{name}"),
                    "creationTimestamp": minutes_ago(0),
                },
                "spec": before.json()["spec"]["jobTemplate"]["spec"],
                "status": {"active": 1},
            });
            let resource = ResourceType::namespaced("batch", "v1", "Job", "jobs");
            let reference = ObjectRef::new(resource, before.namespace(), &name);
            changed(&reference, None, Some(job))
        }
        Change::SetKey { object, key, value } => {
            let text = value.as_text().unwrap_or_default();
            patched(object, json!({"data": {key: text}}))
        }
        Change::RemoveKey { object, key } => {
            let before = find(object)?;
            let mut after = before.json().clone();
            if let Some(data) = after["data"].as_object_mut() {
                data.remove(key);
            }
            changed(object, Some(before), Some(after))
        }
    }
}

/// Fails if an object is not the one that the user reviewed. A cluster does the same.
pub fn check_reviewed(reviewed: &ReviewedChange, present: &[Changed]) -> Result<(), Error> {
    let covers_content = matches!(
        reviewed.change(),
        Change::Apply { .. }
            | Change::Edit { .. }
            | Change::Undo { .. }
            | Change::Scale { .. }
            | Change::SetKey { .. }
            | Change::RemoveKey { .. }
    );
    for (seen, present) in reviewed.effect().iter().zip(present) {
        let (kind, name) = (&present.object.resource.kind, present.object.name());
        let problem = match (&seen.before, &present.before) {
            (Some(seen), Some(present)) if seen.uid() != present.uid() => {
                format!("Another {kind} has the name {name:?} now")
            }
            (Some(seen), Some(present)) if covers_content && content(seen) != content(present) => {
                format!("The {kind} {name:?} changed after your review")
            }
            (Some(_), None) => format!("The {kind} {name:?} disappeared after your review"),
            (None, Some(_)) => format!("The {kind} {name:?} appeared after your review"),
            _ => continue,
        };
        return Err(Error::Outdated(problem));
    }
    Ok(())
}

/// Returns the parts of an object that a review covers.
fn content(object: &Object) -> Value {
    let mut content = object.json().clone();
    if let Some(content) = content.as_object_mut() {
        content.remove("status");
    }
    if let Some(metadata) = content["metadata"].as_object_mut() {
        metadata.remove("resourceVersion");
    }
    content
}

/// Changes only the fields that the user edited.
fn edit(present: &mut Value, original: &Value, edited: &Value) {
    if original == edited {
        return;
    }
    match (&mut *present, original, edited) {
        (Value::Object(present), Value::Object(original), Value::Object(edited)) => {
            present.retain(|name, _| edited.contains_key(name) || !original.contains_key(name));
            for (name, value) in edited {
                let before = original.get(name);
                match (present.get_mut(name), before) {
                    _ if before == Some(value) => {}
                    (Some(present), Some(before)) => edit(present, before, value),
                    _ => {
                        present.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        _ => *present = edited.clone(),
    }
}

fn changed(
    object: &ObjectRef,
    before: Option<Object>,
    after: Option<Value>,
) -> Result<Vec<Changed>, Error> {
    Ok(vec![Changed {
        object: object.clone(),
        before,
        after: after.map(Object::new).transpose()?,
    }])
}
