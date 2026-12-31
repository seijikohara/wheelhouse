//! Finds the owners of objects that take the place of deleted ones.

use std::collections::{HashMap, HashSet};

use futures_util::{StreamExt as _, stream};

use crate::{
    Error,
    connection::Connection,
    discovery::discover,
    object::Object,
    resource::{ObjectRef, Owner, Resource, find_type},
};

/// The number of owners that the crate reads at the same time.
const PARALLEL_OWNERS: usize = 8;

/// Something that the user must know about a change that the API server accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The cluster already deletes the object. The change stays until its end.
    Ending(ObjectRef),
    /// The owner does not exist, or the cluster deletes it. The change has no reference to
    /// it, because the cluster would delete the new object together with its owner.
    LostOwner {
        /// The name of the new object.
        object: String,
        /// The owner.
        owner: Owner,
    },
    /// The owner still manages the new object, and can replace the deleted object itself.
    /// The cluster can then delete one of the two objects.
    Controlled {
        /// The name of the new object.
        object: String,
        /// The owner.
        owner: Owner,
    },
    /// The app cannot read the owner. If the owner does not exist, the cluster deletes the
    /// new object.
    UnknownOwner {
        /// The name of the new object.
        object: String,
        /// The owner.
        owner: Owner,
        /// The reason.
        error: Error,
    },
}

/// The state of an owner.
#[derive(Clone)]
enum State {
    Present,
    Lost,
    Unknown(Error),
}

/// Removes the references to owners that do not exist, and describes the other owners.
///
/// # Errors
///
/// Returns an error if the types of the cluster are not readable.
pub(crate) async fn resolve_owners(
    connection: &Connection,
    objects: &[Object],
    default_namespace: &str,
) -> Result<(Vec<Object>, Vec<Notice>), Error> {
    if objects.iter().all(|object| object.owners().is_empty()) {
        return Ok((objects.to_vec(), Vec::new()));
    }
    let resources = discover(connection).await?;
    let place = |object: &Object| {
        let namespace = object.namespace().unwrap_or(default_namespace);
        namespace.to_owned()
    };
    // The objects of a workload share their owners.
    let owners: HashSet<(String, Owner)> = objects
        .iter()
        .flat_map(|object| {
            let owners = object.owners().into_iter();
            owners.map(|owner| (place(object), owner))
        })
        .collect();
    let states: HashMap<(String, Owner), State> = stream::iter(owners)
        .map(async |(namespace, owner)| {
            let state = look(connection, &resources, &namespace, &owner).await;
            ((namespace, owner), state)
        })
        .buffer_unordered(PARALLEL_OWNERS)
        .collect()
        .await;
    let mut notices = Vec::new();
    let objects = objects.iter().map(|original| {
        let name = original.name().to_owned();
        let mut lost = Vec::new();
        for owner in original.owners() {
            let key = (place(original), owner);
            let state = states.get(&key).cloned().unwrap_or(State::Present);
            let (object, owner) = (name.clone(), key.1);
            match state {
                State::Present if owner.is_controller => {
                    notices.push(Notice::Controlled { object, owner });
                }
                State::Present => {}
                State::Lost => {
                    lost.push(owner.uid.clone());
                    notices.push(Notice::LostOwner { object, owner });
                }
                State::Unknown(error) => notices.push(Notice::UnknownOwner {
                    object,
                    owner,
                    error,
                }),
            }
        }
        without_owners(original, &lost)
    });
    let objects = objects.collect::<Result<Vec<_>, _>>()?;
    Ok((objects, notices))
}

async fn look(
    connection: &Connection,
    resources: &[Resource],
    namespace: &str,
    owner: &Owner,
) -> State {
    // A type without an answer can belong to an extension server that does not run.
    let resource = match find_type(resources, &owner.api_version, &owner.kind) {
        Ok(found) => found.resource.clone(),
        Err(error) => return State::Unknown(error),
    };
    let reference = ObjectRef::new(resource, Some(namespace), &owner.name);
    match connection.object(&reference).await {
        Ok(object) if object.uid() == owner.uid && !object.is_ending() => State::Present,
        // Another object can have the name, such as an owner that the user created again.
        Ok(_) | Err(Error::NotFound(_)) => State::Lost,
        Err(error) => State::Unknown(error),
    }
}

/// Removes the references to some owners.
fn without_owners(object: &Object, lost: &[String]) -> Result<Object, Error> {
    if lost.is_empty() {
        return Ok(object.clone());
    }
    let mut json = object.json().clone();
    let is_lost = |reference: &serde_json::Value| {
        let uid = reference["uid"].as_str().unwrap_or_default();
        lost.iter().any(|lost| lost == uid)
    };
    if let Some(metadata) = json["metadata"].as_object_mut()
        && let Some(references) = metadata
            .get_mut("ownerReferences")
            .and_then(|references| references.as_array_mut())
    {
        references.retain(|reference| !is_lost(reference));
        if references.is_empty() {
            metadata.remove("ownerReferences");
        }
    }
    Object::new(json)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{Change, Control, testing::FakeServer};

    /// The time at which the cluster started a deletion.
    const NOW: &str = "2026-12-31T12:00:00Z";

    /// Starts a cluster with the types ReplicaSet and ConfigMap. `find` returns the code
    /// and the metadata of an object by its name.
    fn serve(find: fn(&str) -> (u16, Value)) -> FakeServer {
        FakeServer::start(move |request, answer| {
            let list = |name: &str, kind: &str| json!({"resources": [{"name": name, "kind": kind, "namespaced": true}]});
            let body = match &*request.path {
                "/api" => json!({"versions": ["v1"]}),
                "/apis" => json!({"groups": [{
                    "versions": [{"groupVersion": "apps/v1"}],
                    "preferredVersion": {"groupVersion": "apps/v1"},
                }]}),
                "/api/v1" => list("configmaps", "ConfigMap"),
                "/apis/apps/v1" => list("replicasets", "ReplicaSet"),
                path => {
                    let name = path.rsplit('/').next().unwrap();
                    if request.method == "PATCH" {
                        let body: Value = serde_json::from_slice(&request.body).unwrap();
                        return answer.json(200, &body);
                    }
                    let (code, metadata) = find(name);
                    let object = json!({"apiVersion": "v1", "kind": "ConfigMap",
                                        "message": "the reason", "metadata": metadata});
                    return answer.json(code, &object);
                }
            };
            answer.json(200, &body);
        })
    }

    fn owner(name: &str, is_controller: bool) -> Value {
        json!({"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": name, "uid": name,
               "controller": is_controller})
    }

    fn create_again(owners: &[Value]) -> Change {
        let settings = json!({"apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": "settings", "namespace": "shop", "ownerReferences": owners}});
        Change::Apply {
            objects: vec![Object::new(settings).unwrap()],
            is_forced: false,
            replaces_deleted: true,
        }
    }

    #[test]
    fn a_new_object_has_no_reference_to_a_lost_owner() {
        let server = serve(|name| match name {
            "present" => (200, json!({"name": name, "uid": name})),
            "other" => (200, json!({"name": name, "uid": "a new one"})),
            "ending" => (
                200,
                json!({"name": name, "uid": name, "deletionTimestamp": NOW}),
            ),
            "secret" => (403, json!({"name": name})),
            _ => (404, json!({"name": name})),
        });
        let cluster = server.connect();
        let control = Control::default();
        let names = ["present", "gone", "other", "ending", "secret"];
        let change = create_again(&names.map(|name| owner(name, name == "present")));
        let reviewed = cluster.preview(&change, &control).unwrap();
        let notices: Vec<(&str, &str)> = reviewed
            .notices()
            .iter()
            .map(|notice| match notice {
                Notice::Controlled { owner, .. } => ("controlled", &*owner.name),
                Notice::LostOwner { owner, .. } => ("lost", &*owner.name),
                Notice::UnknownOwner { owner, error, .. } => {
                    assert_eq!(error, &Error::Forbidden("the reason".to_owned()));
                    ("unknown", &*owner.name)
                }
                Notice::Ending(_) => panic!("{notice:?}"),
            })
            .collect();
        assert_eq!(
            notices,
            [
                ("controlled", "present"),
                ("lost", "gone"),
                ("lost", "other"),
                ("lost", "ending"),
                ("unknown", "secret"),
            ]
        );
        // The app sends exactly the content of the review.
        cluster.perform(&reviewed, &control).unwrap();
        let requests = server.requests();
        let patches = requests.iter().filter(|request| request.method == "PATCH");
        let bodies: Vec<Value> = patches
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert_eq!(bodies.len(), 2);
        for body in bodies {
            let kept = [owner("present", true), owner("secret", false)];
            assert_eq!(body["metadata"]["ownerReferences"], json!(kept));
        }

        let reviewed = cluster
            .preview(&create_again(&[owner("gone", true)]), &control)
            .unwrap();
        let after = reviewed.effect()[0].after.as_ref().unwrap();
        assert!(after.json()["metadata"]["ownerReferences"].is_null());
    }

    #[test]
    fn only_a_new_object_waits_for_the_end_of_a_deletion() {
        let server = serve(|name| {
            let metadata = json!({"name": name, "uid": name, "resourceVersion": "1",
                                  "deletionTimestamp": NOW});
            (200, metadata)
        });
        let cluster = server.connect();
        let control = Control::default();
        let error = cluster.preview(&create_again(&[]), &control).unwrap_err();
        assert!(error.to_string().contains("still deletes"), "{error}");

        let Change::Apply { objects, .. } = create_again(&[]) else {
            unreachable!("the function returns no other change");
        };
        let apply = Change::Apply {
            objects,
            is_forced: false,
            replaces_deleted: false,
        };
        let reviewed = cluster.preview(&apply, &control).unwrap();
        let [Notice::Ending(object)] = reviewed.notices() else {
            panic!("{:?}", reviewed.notices());
        };
        assert_eq!(object.label(), "configmap/settings");
        cluster.perform(&reviewed, &control).unwrap();
    }
}
