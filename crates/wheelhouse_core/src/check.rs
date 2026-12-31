//! Asks the API server whether it accepts a deletion or an eviction, without storing
//! the change.

use serde_json::{Value, json};

use crate::{
    Error,
    connection::Connection,
    request::Call,
    resource::{ObjectRef, ResourceType},
};

/// The part of the message about an admission webhook without this function.
const NO_DRY_RUN: &str = "does not support dry run";
/// The end of the groups that Kubernetes itself defines.
const KUBERNETES_GROUP: &str = ".k8s.io";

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

/// Checks a deletion. `options` are the options of the real deletion.
pub(crate) async fn check_deletion(
    connection: &Connection,
    object: &ObjectRef,
    options: &Value,
) -> Check {
    // The protection refuses every deletion, because it cannot see the options.
    if connection.protection.is_on() {
        return Check::Unavailable("The context is protected".to_owned());
    }
    if !supports_dry_run(connection, &object.resource).await {
        return Check::Unavailable(format!(
            "Another server than the API server can store the objects of the type {}",
            object.resource.kind
        ));
    }
    let call = Call::check_deletion(object.path(), options);
    Check::of(connection.value(&call).await)
}

/// Returns whether the API server itself stores the objects of a type. An extension
/// server can ignore the dry run, and then the check would delete the object.
async fn supports_dry_run(connection: &Connection, resource: &ResourceType) -> bool {
    let (group, version) = (&resource.group, &resource.version);
    if !group.contains('.') || group.ends_with(KUBERNETES_GROUP) {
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
        let resource = ResourceType::namespaced(group, "v1", "Pod", "pods");
        let change = Change::Delete {
            object: ObjectRef::new(resource, Some("shop"), "web"),
            propagation: Propagation::default(),
            grace_seconds: None,
        };
        let reviewed = cluster.preview(&change, &Control::default())?;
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
