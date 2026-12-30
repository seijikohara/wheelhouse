//! Finds the pods of an object.

use std::collections::HashMap;

use serde_json::Value;

use crate::{
    Error,
    connection::Connection,
    error::missing,
    object::Object,
    resource::{ObjectRef, ResourceType},
    watch::{Objects, Query, list},
};

/// The label of the pods of a job.
const JOB_LABEL: &str = "job-name";
/// The parts of a pod status that describe containers, in the order of their start.
const CONTAINER_STATUSES: [&str; 3] = [
    "initContainerStatuses",
    "containerStatuses",
    "ephemeralContainerStatuses",
];

/// Selects the pods of an object. The selection also covers later pods.
pub(crate) struct Selection {
    pub query: Query,
    /// A cron job has no selector. Its pods belong to the jobs of the cron job.
    cron_job: Option<CronJob>,
}

struct CronJob {
    uid: String,
    /// Whether a known job belongs to the cron job.
    jobs: HashMap<String, bool>,
}

impl Selection {
    /// Reads how an object selects its pods.
    pub async fn of(connection: &Connection, target: &ObjectRef) -> Result<Self, Error> {
        if target.resource.is("", "Pod") {
            return Ok(Self::from(Query::object(target)));
        }
        let namespace = target.namespace().unwrap_or_default();
        let object = connection.object(target).await?;
        if target.resource.is("batch", "CronJob") {
            return Ok(Self {
                query: Query::namespace(namespace).with_labels(JOB_LABEL),
                cron_job: Some(CronJob {
                    uid: object.uid().to_owned(),
                    jobs: HashMap::new(),
                }),
            });
        }
        let labels = label_selector(&object.json()["spec"]["selector"]).ok_or_else(|| {
            Error::NotPossible(format!("{} does not select pods", target.label()))
        })?;
        Ok(Self::from(Query::namespace(namespace).with_labels(labels)))
    }

    /// Returns whether a pod of the query belongs to the object.
    pub async fn contains(&mut self, connection: &Connection, pod: &Object) -> Result<bool, Error> {
        let Some(cron_job) = &mut self.cron_job else {
            return Ok(true);
        };
        let owners = pod.owners();
        let Some(job) = owners.iter().find(|owner| owner.kind == "Job") else {
            return Ok(false);
        };
        if let Some(is_member) = cron_job.jobs.get(&job.uid) {
            return Ok(*is_member);
        }
        let reference = ObjectRef::new(ResourceType::jobs(), pod.namespace(), &job.name);
        let is_member = match connection.object(&reference).await {
            Ok(job) => job.owners().iter().any(|owner| owner.uid == cron_job.uid),
            Err(Error::NotFound(_)) => false,
            Err(error) => return Err(error),
        };
        cron_job.jobs.insert(job.uid.clone(), is_member);
        Ok(is_member)
    }

    /// Reads the present pods.
    pub async fn list(&mut self, connection: &Connection) -> Result<Vec<Object>, Error> {
        let resource = ResourceType::pods();
        let format = Objects::of(&resource);
        let mut pods = Vec::new();
        for pod in list(connection, &format, &resource, &self.query).await? {
            if self.contains(connection, &pod).await? {
                pods.push(pod);
            }
        }
        Ok(pods)
    }
}

impl From<Query> for Selection {
    fn from(query: Query) -> Self {
        Self {
            query,
            cron_job: None,
        }
    }
}

/// Writes the selector of an object in the syntax of `kubectl`. Returns `None` if
/// the selector is empty, because an empty one selects nothing or everything.
pub(crate) fn label_selector(selector: &Value) -> Option<String> {
    let mut requirements = Vec::new();
    let is_structured =
        selector["matchLabels"].is_object() || selector["matchExpressions"].is_array();
    // Services have the labels without another level.
    let labels = if is_structured {
        &selector["matchLabels"]
    } else {
        selector
    };
    for (name, value) in labels.as_object().into_iter().flatten() {
        requirements.push(format!("{name}={}", value.as_str()?));
    }
    let expressions = selector["matchExpressions"].as_array().into_iter();
    for expression in expressions.flatten() {
        let name = expression["key"].as_str()?;
        let values = || {
            let values = expression["values"].as_array().into_iter().flatten();
            values
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        };
        requirements.push(match expression["operator"].as_str()? {
            "In" => format!("{name} in ({})", values()),
            "NotIn" => format!("{name} notin ({})", values()),
            "Exists" => name.to_owned(),
            "DoesNotExist" => format!("!{name}"),
            _ => return None,
        });
    }
    (!requirements.is_empty()).then(|| requirements.join(","))
}

/// A container of a pod at one time.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ContainerStatus<'a> {
    pub name: &'a str,
    pub restarts: u64,
    /// Whether the container has a log.
    pub has_started: bool,
    pub is_running: bool,
}

/// Returns the containers of a pod in the order of their start.
pub(crate) fn containers(pod: &Object) -> Vec<ContainerStatus<'_>> {
    let statuses = CONTAINER_STATUSES.iter().flat_map(|field| {
        let statuses = pod.json()["status"][field].as_array();
        statuses.into_iter().flatten()
    });
    statuses
        .map(|status| {
            let is_running = status["state"]["running"].is_object();
            let has_ended = |state: &str| status[state]["terminated"].is_object() && !is_running;
            ContainerStatus {
                name: status["name"].as_str().unwrap_or_default(),
                restarts: status["restartCount"].as_u64().unwrap_or_default(),
                has_started: is_running || has_ended("state") || has_ended("lastState"),
                is_running,
            }
        })
        .collect()
}

/// Returns whether a pod accepts connections. `None` means that it does not run.
pub(crate) fn readiness(pod: &Object) -> Option<bool> {
    let pod = pod.json();
    if pod["status"]["phase"] != "Running" || pod["metadata"]["deletionTimestamp"].is_string() {
        return None;
    }
    let mut conditions = pod["status"]["conditions"].as_array().into_iter().flatten();
    Some(conditions.any(|condition| condition["type"] == "Ready" && condition["status"] == "True"))
}

/// Finds the port of a pod behind the port of a service. A target can be a number
/// or the name of a port of a container.
pub(crate) fn target_port(service_port: &Value, pod: &Object) -> Option<u16> {
    let number = |value: &Value| u16::try_from(value.as_u64()?).ok();
    let target = &service_port["targetPort"];
    let Some(name) = target.as_str() else {
        return number(target).or_else(|| number(&service_port["port"]));
    };
    let containers = pod.json()["spec"]["containers"].as_array()?.iter();
    containers
        .flat_map(|container| container["ports"].as_array().into_iter().flatten())
        .find(|port| port["name"] == name)
        .and_then(|port| number(&port["containerPort"]))
}

/// Returns the container that a command uses without a selection by the user.
pub(crate) fn default_container(pod: &Object) -> Result<&str, Error> {
    let json = pod.json();
    json["metadata"]["annotations"]["kubectl.kubernetes.io/default-container"]
        .as_str()
        .or_else(|| json["spec"]["containers"][0]["name"].as_str())
        .ok_or_else(|| missing(json, "containers"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn pod(content: Value) -> Object {
        let mut pod = json!({"apiVersion": "v1", "kind": "Pod", "metadata": {"name": "a"}});
        for (name, value) in content.as_object().unwrap() {
            pod[name] = value.clone();
        }
        Object::new(pod).unwrap()
    }

    #[test]
    fn writes_every_kind_of_selector() {
        let selector = json!({
            "matchLabels": {"app": "web"},
            "matchExpressions": [
                {"key": "tier", "operator": "In", "values": ["a", "b"]},
                {"key": "zone", "operator": "NotIn", "values": ["c"]},
                {"key": "x", "operator": "Exists"},
                {"key": "y", "operator": "DoesNotExist"},
            ],
        });
        assert_eq!(
            label_selector(&selector).unwrap(),
            "app=web,tier in (a,b),zone notin (c),x,!y"
        );
        let service = json!({"app": "web", "tier": "front"});
        assert_eq!(label_selector(&service).unwrap(), "app=web,tier=front");
        for empty in [Value::Null, json!({}), json!({"matchLabels": {}})] {
            assert_eq!(label_selector(&empty), None);
        }
    }

    #[test]
    fn a_container_has_a_log_after_its_first_start() {
        let status = |name: &str, state: Value, last: Value| json!({"name": name, "restartCount": 2, "state": state, "lastState": last});
        let ended = || json!({"terminated": {"exitCode": 1}});
        let pod = pod(json!({"status": {
            "initContainerStatuses": [status("setup", ended(), json!({}))],
            "containerStatuses": [
                status("web", json!({"running": {}}), ended()),
                status("retry", json!({"waiting": {"reason": "CrashLoopBackOff"}}), ended()),
                status("new", json!({"waiting": {"reason": "ContainerCreating"}}), json!({})),
            ],
        }}));
        let states: Vec<_> = containers(&pod)
            .iter()
            .map(|status| (status.name, status.has_started, status.is_running))
            .collect();
        assert_eq!(
            states,
            [
                ("setup", true, false),
                ("web", true, true),
                ("retry", true, false),
                ("new", false, false)
            ]
        );
    }

    #[test]
    fn a_service_can_name_the_port_of_a_pod() {
        let pod = pod(json!({"spec": {"containers": [
            {"ports": [{"containerPort": 9090}]},
            {"ports": [{"name": "http", "containerPort": 8080}]},
        ]}}));
        let port = |port: Value| target_port(&port, &pod);
        assert_eq!(port(json!({"port": 80, "targetPort": "http"})), Some(8080));
        assert_eq!(port(json!({"port": 80, "targetPort": 81})), Some(81));
        assert_eq!(port(json!({"port": 80})), Some(80));
        assert_eq!(port(json!({"port": 80, "targetPort": "grpc"})), None);
    }
}
