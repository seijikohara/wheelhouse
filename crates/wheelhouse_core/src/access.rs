//! Asks the API server for the permissions of the user.

use serde::Deserialize;
use serde_json::json;

use crate::{Error, connection::Connection, request::Call, resource::ResourceType};

const ACCESS_REVIEWS: &str = "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews";
const RULES_REVIEWS: &str = "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews";
/// The value of a rule that covers everything.
const ANY: &str = "*";

/// The permissions of the user in a namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permissions {
    /// The permissions. Everything else is forbidden.
    pub rules: Vec<PermissionRule>,
    /// Whether the rules contain all permissions. Some clusters decide with an
    /// external program, which cannot list its rules.
    pub is_complete: bool,
}

/// Allows some actions for some objects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PermissionRule {
    /// The actions, such as `delete`.
    pub verbs: Vec<String>,
    /// The groups of the types. The text is empty for the core group.
    #[serde(rename = "apiGroups")]
    pub groups: Vec<String>,
    /// The types, such as `pods` or `pods/log`.
    pub resources: Vec<String>,
    /// The names of the objects. An empty list means all objects.
    #[serde(rename = "resourceNames")]
    pub names: Vec<String>,
}

/// An action on the objects of a cluster.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Action {
    /// The action, such as `delete`.
    pub verb: String,
    /// The type.
    pub resource: ResourceType,
    /// A part of the object, such as `log`.
    pub subresource: Option<String>,
    /// The name of the object. `None` means all objects.
    pub name: Option<String>,
}

impl Action {
    /// Creates an action on all objects of a type.
    pub fn new(verb: &str, resource: ResourceType) -> Self {
        Self {
            verb: verb.to_owned(),
            resource,
            subresource: None,
            name: None,
        }
    }

    /// Selects a part of the objects, such as `log`.
    #[must_use]
    pub fn on(self, subresource: &str) -> Self {
        Self {
            subresource: Some(subresource.to_owned()),
            ..self
        }
    }
}

impl Permissions {
    /// Returns whether the user can perform an action. Returns `None` if the rules
    /// do not decide it. Then ask the API server with
    /// [`Cluster::is_allowed`](crate::Cluster::is_allowed).
    pub fn allow(&self, action: &Action) -> Option<bool> {
        let is_allowed = self.rules.iter().any(|rule| rule.allows(action));
        (is_allowed || self.is_complete).then_some(is_allowed)
    }
}

impl PermissionRule {
    fn allows(&self, action: &Action) -> bool {
        let contains = |values: &[String], value: &str| {
            values.iter().any(|known| known == ANY || known == value)
        };
        let plural = &action.resource.plural;
        let is_resource = match &action.subresource {
            None => contains(&self.resources, plural),
            Some(part) => {
                contains(&self.resources, &format!("{plural}/{part}"))
                    || self.resources.contains(&format!("{ANY}/{part}"))
            }
        };
        let is_name = self.names.is_empty()
            || action
                .name
                .as_ref()
                .is_some_and(|name| self.names.contains(name));
        contains(&self.verbs, &action.verb)
            && contains(&self.groups, &action.resource.group)
            && is_resource
            && is_name
    }
}

/// Reads the permissions of the user in a namespace.
pub(crate) async fn permissions(
    connection: &Connection,
    namespace: &str,
) -> Result<Permissions, Error> {
    #[derive(Deserialize)]
    struct Review {
        status: Status,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        #[serde(default)]
        resource_rules: Vec<PermissionRule>,
        #[serde(default)]
        incomplete: bool,
    }
    let review = json!({
        "apiVersion": "authorization.k8s.io/v1",
        "kind": "SelfSubjectRulesReview",
        "spec": {"namespace": namespace},
    });
    let Review { status } = connection.json(&Call::post(RULES_REVIEWS, &review)).await?;
    Ok(Permissions {
        rules: status.resource_rules,
        is_complete: !status.incomplete,
    })
}

/// Asks whether the user can perform an action.
pub(crate) async fn is_allowed(
    connection: &Connection,
    namespace: Option<&str>,
    action: &Action,
) -> Result<bool, Error> {
    let namespace = namespace.filter(|_| action.resource.is_namespaced);
    let review = json!({
        "apiVersion": "authorization.k8s.io/v1",
        "kind": "SelfSubjectAccessReview",
        "spec": {"resourceAttributes": {
            "namespace": namespace,
            "verb": action.verb,
            "group": action.resource.group,
            "version": action.resource.version,
            "resource": action.resource.plural,
            "subresource": action.subresource,
            "name": action.name,
        }},
    });
    let review = connection
        .value(&Call::post(ACCESS_REVIEWS, &review))
        .await?;
    Ok(review["status"]["allowed"].as_bool().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_covers_only_its_own_parts() {
        let rule = |groups: &[&str], resources: &[&str], names: &[&str]| {
            let texts = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
            PermissionRule {
                verbs: texts(&["get", "delete"]),
                groups: texts(groups),
                resources: texts(resources),
                names: texts(names),
            }
        };
        let permissions = |rule: PermissionRule| Permissions {
            rules: vec![rule],
            is_complete: true,
        };
        let get = Action::new("get", ResourceType::pods());
        let pods = permissions(rule(&[""], &["pods"], &[]));
        assert_eq!(pods.allow(&get), Some(true));
        assert_eq!(pods.allow(&get.clone().on("log")), Some(false));
        let patch = Action::new("patch", ResourceType::pods());
        assert_eq!(pods.allow(&patch), Some(false));
        assert_eq!(
            pods.allow(&Action::new("get", ResourceType::jobs())),
            Some(false)
        );

        let all = permissions(rule(&["*"], &["*"], &[]));
        assert_eq!(all.allow(&get.clone().on("log")), Some(true));
        let logs = permissions(rule(&[""], &["*/log"], &[]));
        assert_eq!(logs.allow(&get.clone().on("log")), Some(true));

        let named = permissions(rule(&[""], &["pods"], &["web"]));
        assert_eq!(named.allow(&get), Some(false));
        let web = Action {
            name: Some("web".to_owned()),
            ..get.clone()
        };
        assert_eq!(named.allow(&web), Some(true));
        let unknown = Permissions {
            is_complete: false,
            ..named
        };
        assert_eq!(unknown.allow(&get), None);
        assert_eq!(unknown.allow(&web), Some(true));
    }
}
