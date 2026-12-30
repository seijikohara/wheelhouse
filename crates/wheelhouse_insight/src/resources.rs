//! The resources that a pod requests and may use.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::{
    Quantity,
    object::{is_sidecar, items, text_entries},
};

/// The amounts of a pod by the name of the resource, such as `cpu` and `memory`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PodResources {
    /// The scheduler reserves these amounts on the node.
    pub requests: BTreeMap<String, Quantity>,
    /// The containers cannot use more than these amounts.
    ///
    /// A resource is missing if at least one container has no limit for it.
    pub limits: BTreeMap<String, Quantity>,
}

type Amounts = BTreeMap<String, Quantity>;

/// Returns the resources of a pod in the same way as the scheduler calculates them.
///
/// The function also accepts a pod template.
pub fn pod_resources(pod: &Value) -> PodResources {
    let spec = &pod["spec"];
    let mut requests = total(spec, "requests");
    let mut limits = total(spec, "limits");
    limits.retain(|resource, _| {
        items(&spec["containers"])
            .iter()
            .all(|container| !container["resources"]["limits"][resource.as_str()].is_null())
    });
    // The amounts of the whole pod replace the sum of the containers.
    requests.extend(amounts(&spec["resources"]["requests"]));
    limits.extend(amounts(&spec["resources"]["limits"]));

    let overhead = amounts(&spec["overhead"]);
    add(&mut requests, &overhead);
    for (resource, amount) in overhead {
        limits.entry(resource).and_modify(|limit| *limit += amount);
    }
    PodResources { requests, limits }
}

/// Reads a map of amounts. The function leaves out amounts with a wrong notation.
pub(crate) fn amounts(value: &Value) -> Amounts {
    let text_amounts = text_entries(value).map(|(name, amount)| (name, amount.parse()));
    // YAML allows an amount without quotes, such as `cpu: 1`.
    let number_amounts = value
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, amount)| amount.is_number())
        .map(|(name, amount)| (name.as_str(), amount.to_string().parse()));
    text_amounts
        .chain(number_amounts)
        .filter_map(|(name, amount)| Some((name.to_owned(), amount.ok()?)))
        .collect()
}

/// Returns the amounts that the containers need together.
fn total(spec: &Value, field: &str) -> Amounts {
    let mut result = Amounts::new();
    for container in items(&spec["containers"]) {
        add(&mut result, &amounts(&container["resources"][field]));
    }
    // An init container runs alone, except for the sidecars that started before it.
    let mut sidecars = Amounts::new();
    let mut peak = Amounts::new();
    for container in items(&spec["initContainers"]) {
        let own = amounts(&container["resources"][field]);
        if is_sidecar(container) {
            add(&mut result, &own);
            add(&mut sidecars, &own);
            raise(&mut peak, &sidecars);
        } else {
            let mut together = sidecars.clone();
            add(&mut together, &own);
            raise(&mut peak, &together);
        }
    }
    raise(&mut result, &peak);
    result
}

fn add(total: &mut Amounts, amounts: &Amounts) {
    for (resource, amount) in amounts {
        *total.entry(resource.clone()).or_default() += *amount;
    }
}

/// Sets each amount to the larger one.
fn raise(total: &mut Amounts, amounts: &Amounts) {
    for (resource, amount) in amounts {
        let entry = total.entry(resource.clone()).or_default();
        *entry = (*entry).max(*amount);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn quantity(text: &str) -> Quantity {
        text.parse().unwrap()
    }

    fn cpu(text: &str) -> Value {
        json!({"resources": {"requests": {"cpu": text}}})
    }

    #[test]
    fn containers_add_up_and_init_containers_set_a_minimum() {
        let mut sidecar = cpu("100m");
        sidecar["restartPolicy"] = "Always".into();
        let request = |init: Value| {
            let pod = json!({"spec": {
                "initContainers": init,
                "containers": [cpu("200m"), cpu("300m")],
            }});
            pod_resources(&pod).requests["cpu"]
        };
        assert_eq!(request(json!([])), quantity("500m"));
        assert_eq!(request(json!([cpu("400m")])), quantity("500m"));
        assert_eq!(request(json!([cpu("2")])), quantity("2"));
        assert_eq!(request(json!([sidecar])), quantity("600m"));
        // The second container runs next to the sidecar, and the first does not.
        assert_eq!(request(json!([cpu("2"), sidecar])), quantity("2"));
        assert_eq!(request(json!([sidecar, cpu("2")])), quantity("2100m"));
    }

    #[test]
    fn a_limit_needs_a_limit_in_every_container() {
        let limited = json!({"resources": {"limits": {"memory": "1Gi"}}});
        let pod = json!({"spec": {"containers": [limited, limited]}});
        assert_eq!(pod_resources(&pod).limits["memory"], quantity("2Gi"));
        let pod = json!({"spec": {"containers": [limited, {}]}});
        assert!(pod_resources(&pod).limits.is_empty());
    }

    #[test]
    fn the_amounts_of_the_pod_replace_the_sum() {
        let pod = json!({"spec": {
            "containers": [cpu("1"), cpu("1")],
            "resources": {"requests": {"cpu": 3}},
            "overhead": {"cpu": "250m", "memory": "64Mi"},
        }});
        let resources = pod_resources(&pod);
        assert_eq!(resources.requests["cpu"], quantity("3250m"));
        assert_eq!(resources.requests["memory"], quantity("64Mi"));
        assert!(resources.limits.is_empty());
    }

    #[test]
    fn unknown_forms_have_no_amounts() {
        for pod in [
            json!(null),
            json!({"spec": {"containers": "a"}}),
            json!({"spec": {"containers": [null, {"resources": {"requests": {"cpu": "many"}}}]}}),
        ] {
            assert_eq!(pod_resources(&pod), PodResources::default(), "{pod}");
        }
    }
}
