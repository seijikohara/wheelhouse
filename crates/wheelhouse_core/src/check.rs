//! Asks the API server whether it accepts a deletion or an eviction, without storing
//! the change.

use std::{collections::HashMap, pin::pin, time::Duration};

use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use tokio::{sync::OnceCell, time::sleep};

use crate::{
    Error,
    connection::Connection,
    request::Call,
    resource::{ObjectRef, ResourceType},
};

/// The part of the message about an admission webhook without this function.
const NO_DRY_RUN: &str = "does not support dry run";
/// The groups that the API server itself stores. An extension server can use another name
/// with the same end, such as `metrics.k8s.io`.
const BUILT_IN_GROUPS: [&str; 23] = [
    "",
    "admissionregistration.k8s.io",
    "apiextensions.k8s.io",
    "apiregistration.k8s.io",
    "apps",
    "authentication.k8s.io",
    "authorization.k8s.io",
    "autoscaling",
    "batch",
    "certificates.k8s.io",
    "coordination.k8s.io",
    "discovery.k8s.io",
    "events.k8s.io",
    "flowcontrol.apiserver.k8s.io",
    "internal.apiserver.k8s.io",
    "networking.k8s.io",
    "node.k8s.io",
    "policy",
    "rbac.authorization.k8s.io",
    "resource.k8s.io",
    "scheduling.k8s.io",
    "storage.k8s.io",
    "storagemigration.k8s.io",
];
/// The number of checks at the same time.
const PARALLEL_CHECKS: usize = 8;
/// The time for all checks of a change together. A webhook can delay each answer by up to
/// 30 seconds, and the user can decide without the answers.
const CHECK_TIME: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(10)
};

/// The answer of the API server to the check of a deletion or of an eviction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Check {
    /// The API server accepts the change.
    #[default]
    Accepted,
    /// The API server refuses the change at the moment. The error has the reason.
    Refused(Error),
    /// The API server cannot answer. The text has the reason.
    Unavailable(String),
}

impl Check {
    /// Reads the answer to a dry run.
    pub(crate) fn of(result: Result<Value, Error>) -> Self {
        match result {
            Ok(_) => Self::Accepted,
            Err(Error::Invalid(message)) if message.contains(NO_DRY_RUN) => {
                Self::Unavailable(message)
            }
            Err(error) if error.is_temporary() => Self::Unavailable(error.to_string()),
            Err(error) => Self::Refused(error),
        }
    }
}

/// Runs the checks at the same time, and returns their answers in the order of the
/// items. After [`CHECK_TIME`], the other checks end without an answer.
pub(crate) async fn check_all<T>(items: &[T], check: impl AsyncFn(&T) -> Check) -> Vec<Check> {
    let mut answers: Vec<Option<Check>> = items.iter().map(|_| None).collect();
    let check = &check;
    let mut running = pin!(
        stream::iter(items.iter().enumerate())
            .map(async |(index, item)| (index, check(item).await))
            .buffer_unordered(PARALLEL_CHECKS)
            .take_until(sleep(CHECK_TIME))
    );
    while let Some((index, answer)) = running.next().await {
        answers[index] = Some(answer);
    }
    let late = || {
        Check::Unavailable(format!(
            "The cluster did not answer within {} seconds",
            CHECK_TIME.as_secs()
        ))
    };
    let answers = answers.into_iter();
    answers.map(|answer| answer.unwrap_or_else(late)).collect()
}

/// A deletion with the options of the real one.
pub(crate) struct Deletion<'a> {
    pub object: &'a ObjectRef,
    pub options: Value,
}

/// Checks some deletions.
pub(crate) async fn check_deletions(
    connection: &Connection,
    deletions: &[Deletion<'_>],
) -> Vec<Check> {
    // The protection refuses every deletion, because it cannot see the options.
    if connection.protection.is_on() {
        let answer = Check::Unavailable("The context is protected".to_owned());
        return vec![answer; deletions.len()];
    }
    // The objects of a type share one answer.
    let types = deletions.iter().map(|deletion| &deletion.object.resource);
    let types: HashMap<&ResourceType, OnceCell<bool>> =
        types.map(|resource| (resource, OnceCell::new())).collect();
    check_all(deletions, async |Deletion { object, options }| {
        let resource = &object.resource;
        let is_supported = types[resource]
            .get_or_init(|| supports_dry_run(connection, resource))
            .await;
        if !is_supported {
            return Check::Unavailable(format!(
                "Another server than the API server can store the objects of the type {}",
                resource.kind
            ));
        }
        let call = Call::check_deletion(object.path(), options);
        Check::of(connection.value(&call).await)
    })
    .await
}

/// Returns whether the API server itself stores the objects of a type. An extension
/// server can ignore the dry run, and then the check would delete the object.
async fn supports_dry_run(connection: &Connection, resource: &ResourceType) -> bool {
    let (group, version) = (&resource.group, &resource.version);
    if BUILT_IN_GROUPS.contains(&&**group) {
        return true;
    }
    let path = format!("/apis/apiregistration.k8s.io/v1/apiservices/{version}.{group}");
    let service = connection.value(&Call::get(path)).await;
    // The entry of a custom resource definition names no service.
    service.is_ok_and(|service| service["spec"].is_object() && service["spec"]["service"].is_null())
}

/// Returns the options of a deletion for a dry run.
pub(crate) fn with_dry_run(options: &Value) -> Value {
    let mut options = options.clone();
    options["dryRun"] = json!(["All"]);
    options
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Instant};

    use super::*;
    use crate::{
        Change, Cluster, Control, Propagation,
        testing::{FakeServer, Request},
    };

    /// Starts a cluster that answers each check with a code and a message. `service` is
    /// the server that stores the objects of the group `example.com`.
    fn serve(code: u16, message: &'static str, service: Value) -> FakeServer {
        FakeServer::start(move |request, answer| {
            if request.path.contains("/apiservices/") {
                return answer.json(200, &json!({"spec": {"service": service}}));
            }
            if request.method == "GET" {
                let metadata = json!({"name": "web", "namespace": "shop", "uid": "1"});
                let kind = json!({"apiVersion": "v1", "kind": "Pod", "metadata": metadata});
                return answer.json(200, &kind);
            }
            // The API server reads only one of the two places.
            assert_eq!(request.query, "dryRun=All");
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["dryRun"], json!(["All"]));
            assert_eq!(body["preconditions"]["uid"], "1");
            answer.json(code, &json!({"kind": "Status", "message": message}));
        })
    }

    fn check(cluster: &Cluster, group: &str) -> Result<Check, Error> {
        let reviewed = cluster.preview(&delete(group, "web"), &Control::default())?;
        Ok(reviewed.check().clone())
    }

    fn deletions(server: &FakeServer) -> usize {
        let is_deletion = |request: &&Request| request.method == "DELETE";
        server.requests().iter().filter(is_deletion).count()
    }

    #[test]
    fn a_deletion_has_the_answer_of_the_cluster() {
        let ask = |code, message| {
            let server = serve(code, message, Value::Null);
            check(&server.connect(), "")
        };
        assert_eq!(ask(200, ""), Ok(Check::Accepted));
        let forbidden = Error::Forbidden("pods is forbidden".to_owned());
        assert_eq!(ask(403, "pods is forbidden"), Ok(Check::Refused(forbidden)));
        let webhook = "admission webhook \"a\" does not support dry run";
        assert_eq!(
            ask(400, webhook),
            Ok(Check::Unavailable(webhook.to_owned()))
        );
        let busy = ask(503, "busy");
        assert!(matches!(busy, Ok(Check::Unavailable(_))), "{busy:?}");
        let gone = ask(404, "gone");
        assert_eq!(gone, Err(Error::NotFound("gone".to_owned())));
    }

    /// Returns the deletion of an object of a group.
    fn delete(group: &str, name: &str) -> Change {
        let resource = ResourceType::namespaced(group, "v1", "Pod", "pods");
        Change::Delete {
            object: ObjectRef::new(resource, Some("shop"), name),
            propagation: Propagation::default(),
            grace_seconds: None,
        }
    }

    #[test]
    fn the_objects_of_a_type_share_one_look_at_its_server() {
        let server = serve(200, "", Value::Null);
        let changes = ["a", "b", "c", "d"].map(|name| delete("example.com", name));
        let reviewed = server.connect().preview_all(&changes, &Control::default());
        for reviewed in reviewed.unwrap() {
            assert_eq!(reviewed.unwrap().check(), &Check::Accepted);
        }
        let requests = server.requests();
        let looks = requests
            .iter()
            .filter(|request| request.path.contains("/apiservices/"));
        assert_eq!((looks.count(), deletions(&server)), (1, 4));
    }

    #[test]
    fn a_late_answer_does_not_block_the_others() {
        let server = FakeServer::start(|request, answer| {
            let name = request.path.rsplit('/').next().unwrap_or_default();
            if request.method == "DELETE" && name == "slow" {
                thread::sleep(3 * CHECK_TIME);
            }
            let metadata = json!({"name": name, "namespace": "shop", "uid": name});
            answer.json(
                200,
                &json!({"apiVersion": "v1", "kind": "Pod", "metadata": metadata}),
            );
        });
        let cluster = server.connect();
        let changes = ["a", "slow", "b"].map(|name| delete("", name));
        let start = Instant::now();
        let reviewed = cluster.preview_all(&changes, &Control::default()).unwrap();
        assert!(start.elapsed() < 2 * CHECK_TIME, "{:?}", start.elapsed());
        let checks = reviewed.into_iter().map(|reviewed| reviewed.unwrap());
        let checks: Vec<Check> = checks.map(|reviewed| reviewed.check().clone()).collect();
        assert_eq!(
            (&checks[0], &checks[2]),
            (&Check::Accepted, &Check::Accepted)
        );
        let Check::Unavailable(reason) = &checks[1] else {
            panic!("{checks:?}");
        };
        assert!(reason.contains("did not answer within"), "{reason}");
    }

    #[test]
    fn an_extension_server_can_have_a_name_of_kubernetes() {
        for (group, looks) in [
            ("batch", 0),
            ("networking.k8s.io", 0),
            ("metrics.k8s.io", 1),
            ("shops", 1),
        ] {
            let server = serve(200, "", json!({"name": "extension", "namespace": "shop"}));
            let answer = check(&server.connect(), group).unwrap();
            assert_eq!(answer == Check::Accepted, looks == 0, "{group}: {answer:?}");
            assert_eq!(deletions(&server), 1 - looks, "{group}");
        }
    }

    #[test]
    fn a_check_never_deletes_an_object() {
        // An extension server can ignore the dry run.
        let server = serve(200, "", json!({"name": "extension", "namespace": "shop"}));
        let answer = check(&server.connect(), "example.com").unwrap();
        assert!(matches!(answer, Check::Unavailable(_)), "{answer:?}");
        assert_eq!(deletions(&server), 0);
        let server = serve(200, "", Value::Null);
        let cluster = server.connect();
        assert_eq!(check(&cluster, "example.com"), Ok(Check::Accepted));
        assert_eq!(deletions(&server), 1);
        cluster.set_protected(true);
        let answer = check(&cluster, "").unwrap();
        assert!(matches!(answer, Check::Unavailable(_)), "{answer:?}");
        assert_eq!(deletions(&server), 1);
    }
}
