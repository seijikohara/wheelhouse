//! Finds the types in the API of a cluster.

use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use kube::core::discovery::v2::{
    ACCEPT_AGGREGATED_DISCOVERY_V2, APIGroupDiscoveryList, APIResourceDiscovery,
};
use serde_json::Value;

use crate::{
    Error,
    connection::Connection,
    request::Call,
    resource::{Resource, ResourceType, Section},
};

/// The number of groups that the crate reads at the same time.
const PARALLEL_GROUPS: usize = 8;
/// Sorts versions without a stable release behind the others.
const UNSTABLE_MARKS: [&str; 2] = ["alpha", "beta"];

/// Reads all types. Each type has only the version that the API server prefers.
pub(crate) async fn discover(connection: &Connection) -> Result<Vec<Resource>, Error> {
    let mut resources = Vec::new();
    for root in ["/api", "/apis"] {
        let call = Call::get(root).accept(ACCEPT_AGGREGATED_DISCOVERY_V2);
        let answer = connection.value(&call).await?;
        if answer["kind"] == "APIGroupDiscoveryList" {
            let list: APIGroupDiscoveryList = serde_json::from_value(answer)
                .map_err(|_| Error::UnknownResponse(root.to_owned()))?;
            resources.extend(read_aggregated(list));
        } else {
            // API servers before version 1.26 return only the names of the groups.
            resources.extend(read_groups(connection, root, &answer).await?);
        }
    }
    let mut resources = keep_preferred(resources);
    resources.sort_by(|a, b| {
        (a.section, &a.resource.kind, &a.resource.group).cmp(&(
            b.section,
            &b.resource.kind,
            &b.resource.group,
        ))
    });
    Ok(resources)
}

fn read_aggregated(list: APIGroupDiscoveryList) -> Vec<Resource> {
    let mut resources = Vec::new();
    for group in list.items {
        let name = group
            .metadata
            .and_then(|metadata| metadata.name)
            .unwrap_or_default();
        for version in group.versions {
            let version_name = version.version.unwrap_or_default();
            resources.extend(
                version
                    .resources
                    .into_iter()
                    .filter_map(|resource| read_resource(&name, &version_name, resource)),
            );
        }
    }
    resources
}

fn read_resource(group: &str, version: &str, resource: APIResourceDiscovery) -> Option<Resource> {
    let kind = resource.response_kind?.kind?;
    Some(Resource {
        section: Section::of(group, &kind),
        resource: ResourceType {
            group: group.to_owned(),
            version: version.to_owned(),
            kind,
            plural: resource.resource?,
            is_namespaced: resource.scope.as_deref() == Some("Namespaced"),
        },
        short_names: resource.short_names,
        categories: resource.categories,
        verbs: resource.verbs,
        subresources: resource
            .subresources
            .into_iter()
            .filter_map(|subresource| subresource.subresource)
            .collect(),
    })
}

/// Reads the types with one request for each version of each group.
async fn read_groups(
    connection: &Connection,
    root: &str,
    answer: &Value,
) -> Result<Vec<Resource>, Error> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    // The core group has a list of versions. The other groups have a list each.
    let api_versions: Vec<String> = if root == "/api" {
        let versions = answer["versions"].as_array().into_iter().flatten();
        versions.filter_map(text).collect()
    } else {
        let groups = answer["groups"].as_array().into_iter().flatten();
        groups
            .flat_map(|group| {
                let preferred = text(&group["preferredVersion"]["groupVersion"]);
                let versions = group["versions"].as_array().into_iter().flatten();
                let others = versions
                    .filter_map(|version| text(&version["groupVersion"]))
                    .filter(|version| Some(version) != preferred.as_ref())
                    .collect::<Vec<_>>();
                preferred.clone().into_iter().chain(others)
            })
            .collect()
    };
    stream::iter(api_versions)
        .map(|api_version| async move {
            let list = connection
                .value(&Call::get(format!("{root}/{api_version}")))
                .await;
            match list {
                Ok(list) => Ok(read_list(&api_version, &list)),
                // A broken extension must not hide the other types.
                Err(Error::Rejected { message, .. } | Error::NotFound(message)) => {
                    log::warn!("The API group {api_version} is not available: {message}");
                    Ok(Vec::new())
                }
                Err(error) => Err(error),
            }
        })
        .buffered(PARALLEL_GROUPS)
        .try_concat()
        .await
}

/// Reads the types of one version. The list contains the subresources as separate
/// entries with a slash in the name.
fn read_list(api_version: &str, list: &Value) -> Vec<Resource> {
    let (group, version) = crate::resource::split_api_version(api_version);
    let texts = |value: &Value| -> Vec<String> {
        let values = value.as_array().into_iter().flatten();
        values
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let entries: Vec<&Value> = list["resources"].as_array().into_iter().flatten().collect();
    let names = |entry: &Value| entry["name"].as_str().unwrap_or_default().to_owned();
    entries
        .iter()
        .filter(|entry| !names(entry).contains('/'))
        .map(|entry| {
            let plural = names(entry);
            let kind = entry["kind"].as_str().unwrap_or_default().to_owned();
            let subresources = entries
                .iter()
                .filter_map(|other| {
                    let name = names(other);
                    let (parent, part) = name.split_once('/')?;
                    (parent == plural).then(|| part.to_owned())
                })
                .collect();
            Resource {
                section: Section::of(group, &kind),
                resource: ResourceType {
                    group: group.to_owned(),
                    version: version.to_owned(),
                    kind,
                    plural,
                    is_namespaced: entry["namespaced"].as_bool().unwrap_or_default(),
                },
                short_names: texts(&entry["shortNames"]),
                categories: texts(&entry["categories"]),
                verbs: texts(&entry["verbs"]),
                subresources,
            }
        })
        .collect()
}

/// Keeps one version of each type. The versions of a group arrive in the order of
/// the preference, but a stable version of a type is better than an earlier
/// unstable one.
fn keep_preferred(resources: Vec<Resource>) -> Vec<Resource> {
    let is_unstable = |resource: &Resource| {
        UNSTABLE_MARKS
            .iter()
            .any(|mark| resource.resource.version.contains(mark))
    };
    let mut kept: Vec<Resource> = Vec::new();
    for resource in resources {
        let known = kept.iter_mut().find(|known| {
            known.resource.group == resource.resource.group
                && known.resource.plural == resource.resource.plural
        });
        match known {
            None => kept.push(resource),
            Some(known) if is_unstable(known) && !is_unstable(&resource) => *known = resource,
            Some(_) => {}
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_the_list_of_an_old_api_server() {
        let list = json!({"resources": [
            {"name": "deployments", "kind": "Deployment", "namespaced": true,
             "verbs": ["get", "list"], "shortNames": ["deploy"], "categories": ["all"]},
            {"name": "deployments/scale", "kind": "Scale", "namespaced": true, "verbs": ["get"]},
        ]});
        let resources = read_list("apps/v1", &list);
        assert_eq!(resources.len(), 1);
        assert_eq!(
            resources[0].resource.path(Some("a")),
            "/apis/apps/v1/namespaces/a/deployments"
        );
        assert_eq!(resources[0].subresources, ["scale"]);
        assert!(resources[0].supports("list") && !resources[0].supports("delete"));
        assert_eq!(read_list("v1", &json!({})), []);
    }

    #[test]
    fn keeps_the_best_version_of_each_type() {
        let resource = |version: &str, plural: &str| {
            let list = json!({"resources": [{"name": plural, "kind": plural}]});
            read_list(&format!("example.com/{version}"), &list).remove(0)
        };
        let kept = keep_preferred(vec![
            resource("v2beta1", "apples"),
            resource("v2beta1", "pears"),
            resource("v1", "apples"),
            resource("v1", "plums"),
            resource("v1alpha1", "plums"),
        ]);
        let names: Vec<_> = kept
            .iter()
            .map(|kept| (&*kept.resource.plural, &*kept.resource.version))
            .collect();
        assert_eq!(
            names,
            [("apples", "v1"), ("pears", "v2beta1"), ("plums", "v1")]
        );
    }
}
