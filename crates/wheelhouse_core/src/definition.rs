//! Finds the part of an object that a new object with the same content needs.

use serde_json::{Map, Value};

use crate::{Error, changes::JOB_LABELS, object::Object};

/// The metadata that the API server writes.
const SERVER_METADATA: [&str; 8] = [
    "creationTimestamp",
    "deletionGracePeriodSeconds",
    "deletionTimestamp",
    "generation",
    "managedFields",
    "resourceVersion",
    "selfLink",
    "uid",
];
/// The annotations that describe the state of one object, not the wish of the user.
const STATE_ANNOTATIONS: [&str; 6] = [
    "deployment.kubernetes.io/revision",
    BOUND_BY_CONTROLLER,
    "pv.kubernetes.io/bind-completed",
    "volume.beta.kubernetes.io/storage-provisioner",
    "volume.kubernetes.io/selected-node",
    "volume.kubernetes.io/storage-provisioner",
];
/// Marks a claim whose volume the cluster selected.
const BOUND_BY_CONTROLLER: &str = "pv.kubernetes.io/bound-by-controller";
/// The address of a Service that has no address by intention.
const NO_ADDRESS: &str = "None";

fn remove(parent: &mut Value, names: &[&str]) {
    if let Some(fields) = parent.as_object_mut() {
        fields.retain(|name, _| !names.contains(&name.as_str()));
    }
}

/// Removes fields of a map in the metadata, and the map if nothing remains.
fn remove_metadata(metadata: &mut Value, part: &str, names: &[&str]) {
    let Some(metadata) = metadata.as_object_mut() else {
        return;
    };
    if let Some(values) = metadata.get_mut(part) {
        remove(values, names);
    }
    if metadata
        .get(part)
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
    {
        metadata.remove(part);
    }
}

impl Object {
    /// Returns the object without the fields that the cluster added, for the creation of
    /// a new object with the same name.
    ///
    /// # Errors
    ///
    /// Returns an error if the object has no type.
    pub fn definition(&self) -> Result<Self, Error> {
        let mut json = self.json().clone();
        remove(&mut json, &["status"]);
        let is_bound_by_cluster = json["metadata"]["annotations"][BOUND_BY_CONTROLLER].is_string();
        remove(&mut json["metadata"], &SERVER_METADATA);
        remove_metadata(&mut json["metadata"], "annotations", &STATE_ANNOTATIONS);
        match (self.api_version(), self.kind()) {
            // The scheduler selects the node, and a new pod cannot have these containers.
            ("v1", "Pod") => remove(&mut json["spec"], &["nodeName", "ephemeralContainers"]),
            // Another Service can have the address in the meantime.
            ("v1", "Service") if json["spec"]["clusterIP"] != NO_ADDRESS => {
                remove(&mut json["spec"], &["clusterIP", "clusterIPs"]);
            }
            // The cluster can delete the volume together with the claim.
            ("v1", "PersistentVolumeClaim") if is_bound_by_cluster => {
                remove(&mut json["spec"], &["volumeName"]);
            }
            // The volume accepts only the claim with the identifier.
            ("v1", "PersistentVolume") if json["spec"]["claimRef"].is_object() => {
                remove(&mut json["spec"]["claimRef"], &["resourceVersion", "uid"]);
            }
            ("batch/v1", "Job") if json["spec"]["manualSelector"] != true => {
                remove(&mut json["spec"], &["selector"]);
                remove_metadata(&mut json["metadata"], "labels", &JOB_LABELS);
                let template = &mut json["spec"]["template"]["metadata"];
                remove_metadata(template, "labels", &JOB_LABELS);
            }
            _ => {}
        }
        Self::new(json)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn definition(json: Value) -> Value {
        let object = Object::new(json).unwrap();
        object.definition().unwrap().json().clone()
    }

    #[test]
    fn a_definition_has_no_field_of_the_server() {
        let settings = json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {
                "name": "settings", "namespace": "shop", "uid": "1", "resourceVersion": "7",
                "generation": 2, "creationTimestamp": "2026-12-30T12:00:00Z",
                "deletionTimestamp": "2026-12-31T12:00:00Z", "deletionGracePeriodSeconds": 0,
                "labels": {"app": "web"}, "finalizers": ["example.com/keep"],
            },
            "data": {"region": "eu"}, "status": {"phase": "Active"},
        });
        assert_eq!(
            definition(settings),
            json!({
                "apiVersion": "v1", "kind": "ConfigMap",
                "metadata": {
                    "name": "settings", "namespace": "shop",
                    "labels": {"app": "web"}, "finalizers": ["example.com/keep"],
                },
                "data": {"region": "eu"},
            })
        );
        let web = json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {
                "name": "web",
                "annotations": {"deployment.kubernetes.io/revision": "3"},
            },
            "spec": {"replicas": 2},
        });
        assert_eq!(definition(web)["metadata"], json!({"name": "web"}));
    }

    #[test]
    fn a_new_object_gets_its_own_place() {
        let spec = |kind: &str, annotations: Value, spec: Value| {
            let object = definition(json!({
                "apiVersion": "v1", "kind": kind,
                "metadata": {"name": "a", "annotations": annotations}, "spec": spec,
            }));
            object["spec"].clone()
        };
        let pod = json!({"nodeName": "node-a", "ephemeralContainers": [{}], "containers": []});
        assert_eq!(spec("Pod", json!({}), pod), json!({"containers": []}));
        let service =
            json!({"clusterIP": "10.0.0.7", "clusterIPs": ["10.0.0.7"], "type": "ClusterIP"});
        assert_eq!(
            spec("Service", json!({}), service),
            json!({"type": "ClusterIP"})
        );
        let headless = json!({"clusterIP": "None", "clusterIPs": ["None"]});
        assert_eq!(spec("Service", json!({}), headless.clone()), headless);

        let claim = json!({"volumeName": "pvc-1", "storageClassName": "fast"});
        assert_eq!(
            spec("PersistentVolumeClaim", json!({}), claim.clone()),
            claim
        );
        let bound = json!({BOUND_BY_CONTROLLER: "yes"});
        assert_eq!(
            spec("PersistentVolumeClaim", bound, claim),
            json!({"storageClassName": "fast"})
        );
        let volume = json!({"claimRef": {"name": "data", "uid": "1", "resourceVersion": "2"}});
        assert_eq!(
            spec("PersistentVolume", json!({}), volume),
            json!({"claimRef": {"name": "data"}})
        );
    }

    #[test]
    fn a_job_gets_a_new_selector() {
        let job = |is_manual: bool| {
            json!({
                "apiVersion": "batch/v1", "kind": "Job",
                "metadata": {"name": "report", "labels": {"job-name": "report"}},
                "spec": {
                    "manualSelector": is_manual,
                    "selector": {"matchLabels": {"job-name": "report"}},
                    "template": {"metadata": {"labels": {"app": "a", "job-name": "report"}}},
                },
            })
        };
        assert_eq!(definition(job(true)), job(true));
        let new = definition(job(false));
        assert_eq!(new["metadata"], json!({"name": "report"}));
        assert_eq!(new["spec"]["selector"], Value::Null);
        assert_eq!(
            new["spec"]["template"]["metadata"]["labels"],
            json!({"app": "a"})
        );
    }
}
