//! The problems between an Ingress, a Service, and its pods.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{Diagnosis, Draft, is_ready, list, workload::KINDS, workload::desired_pods};
use crate::{
    ObjectRef, Problem, Severity,
    ingress::{Backend, backends, tls_secrets},
    object::{items, long_running_containers, name, namespace, template, text},
    selector::Selector,
};

const NETWORK_GROUP: &str = "networking.k8s.io";

/// The number of ports that a sentence lists.
const MAX_LISTED_PORTS: usize = 5;

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_services(&mut self) {
        // A broken Service matters more if an Ingress sends requests to it.
        let routed: HashSet<(&str, &str)> = self
            .snapshot
            .of_kind(NETWORK_GROUP, "Ingress")
            .iter()
            .flat_map(|ingress| {
                backends(ingress).map(|backend| (namespace(ingress), backend.service))
            })
            .collect();
        let templates = self.templates();
        for service in self.snapshot.of_kind("", "Service") {
            let spec = &service["spec"];
            let selector = Selector::from_labels(&spec["selector"]);
            // Without a selector, another program sets the addresses.
            if selector.is_empty() || spec["type"] == "ExternalName" {
                continue;
            }
            let mut pods = self.snapshot.pods_matching(namespace(service), &selector);
            pods.retain(|pod| {
                pod["metadata"]["deletionTimestamp"].is_null()
                    && !matches!(text(&pod["status"]["phase"]), "Succeeded" | "Failed")
            });
            if pods.is_empty() {
                let severity = if routed.contains(&(namespace(service), name(service))) {
                    Severity::Critical
                } else {
                    Severity::Warning
                };
                let templates = templates
                    .get(namespace(service))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if let Some(draft) = self.no_matching_pods(service, &selector, templates, severity)
                {
                    self.drafts.add(draft);
                }
                continue;
            }
            if !pods.iter().any(|pod| is_ready(pod)) {
                let broken = pods
                    .iter()
                    .find_map(|pod| self.broken_pods.get(&(namespace(pod), name(pod))).copied());
                if let Some(id) = broken {
                    self.drafts.affect(id, service, Severity::Critical);
                }
            }
            for draft in wrong_ports(service, &pods) {
                self.drafts.add(draft);
            }
        }
    }

    /// Returns the workloads of each namespace with the labels of their pods.
    fn templates(&self) -> HashMap<&'a str, Vec<(&'a Value, &'a Value)>> {
        let mut templates: HashMap<&str, Vec<_>> = HashMap::new();
        for (group, kind) in KINDS
            .into_iter()
            .chain([("batch", "Job"), ("batch", "CronJob")])
        {
            for workload in self.snapshot.of_kind(group, kind) {
                templates
                    .entry(namespace(workload))
                    .or_default()
                    .push((*workload, &template(workload)["metadata"]["labels"]));
            }
        }
        templates
    }

    fn no_matching_pods(
        &self,
        service: &'a Value,
        selector: &Selector,
        templates: &[(&'a Value, &'a Value)],
        severity: Severity,
    ) -> Option<Draft> {
        // Without the workloads, a workload with zero replicas looks like a mistake.
        let is_certain = [("", "Pod"), ("apps", "Deployment"), ("apps", "StatefulSet")]
            .into_iter()
            .all(|(group, kind)| self.snapshot.is_complete(group, kind));
        if !is_certain {
            return None;
        }
        // The workload has no pods for another reason, such as zero replicas.
        if templates.iter().any(|(_, labels)| selector.matches(labels)) {
            return None;
        }
        let wanted: Vec<String> = selector
            .labels
            .iter()
            .map(|(key, value)| format!("`{key}={value}`"))
            .collect();
        let shared_labels = |labels: &Value| {
            let labels = selector
                .labels
                .iter()
                .filter(|(key, value)| labels[*key] == *value);
            labels.count()
        };
        // A workload with some of the labels, or with a similar name, is the likely
        // target.
        let near = templates
            .iter()
            .filter(|(workload, labels)| {
                desired_pods(workload) > 0
                    && (shared_labels(labels) > 0 || name(workload) == name(service))
            })
            .max_by_key(|(workload, labels)| {
                (shared_labels(labels), name(workload) == name(service))
            });
        let hint = near.map(|(workload, labels)| {
            let different = selector.labels.iter().find_map(|(key, value)| {
                (labels[*key] != *value).then(|| match labels[*key].as_str() {
                    Some(actual) => format!("`{key}={actual}`"),
                    None => format!("no label `{key}`"),
                })
            });
            (
                ObjectRef::of(workload),
                format!(
                    " The most likely cause is a wrong label, because the {} `{}` has {}.",
                    text(&workload["kind"]),
                    name(workload),
                    different.unwrap_or_default()
                ),
            )
        });
        let (target, hint) = hint.unwrap_or_default();
        let draft = Draft::new(
            Problem::NoMatchingPods,
            severity,
            ObjectRef::of(service)?,
            "has no pods behind it",
            format!(
                "The Service sends requests to pods with {}, but no pod has these labels, so all \
                 requests fail.{hint}",
                list(&wanted)
            ),
        )
        .field(service, "spec.selector", &service["spec"]["selector"]);
        let compare = "Compare `spec.selector` of the Service with the labels in the pod template \
                       of the workload.";
        let draft = match target {
            Some(target) => draft.step_at(compare, target),
            None => draft.step(compare),
        };
        Some(draft.step("If nobody uses the Service anymore, delete it."))
    }

    pub(super) fn check_ingresses(&mut self) {
        for ingress in self.snapshot.of_kind(NETWORK_GROUP, "Ingress") {
            let drafts: Vec<Draft> = backends(ingress)
                .filter_map(|backend| self.broken_backend(ingress, &backend))
                .chain(tls_secrets(ingress).filter_map(|secret| self.missing_tls(ingress, secret)))
                .chain(self.missing_class(ingress))
                .collect();
            for draft in drafts {
                self.drafts.add(draft);
            }
        }
    }

    fn broken_backend(&self, ingress: &'a Value, backend: &Backend<'a>) -> Option<Draft> {
        let namespace = namespace(ingress);
        let subject = ObjectRef::of(ingress)?;
        let Backend {
            host,
            path,
            service: service_name,
            port,
        } = *backend;
        let requests = match (host, path) {
            ("", "") => "Requests without a matching rule".to_owned(),
            ("", path) => format!("Requests for `{path}`"),
            (host, path) => format!("Requests for `{host}{path}`"),
        };
        if self
            .snapshot
            .is_missing("", "Service", namespace, service_name)
        {
            let hint = self.spelling_hint("", "Service", namespace, service_name);
            return Some(
                Draft::new(
                    Problem::BrokenIngress,
                    Severity::Critical,
                    subject,
                    format!("sends requests to the Service {service_name}, which does not exist"),
                    format!(
                        "{requests} fail, because the namespace `{namespace}` does not contain the \
                         Service `{service_name}`.{hint}"
                    ),
                )
                .cause(service_name)
                .field(ingress, "backend.service.name", &service_name.into())
                .step(format!(
                    "Create the Service `{service_name}`, or correct the name in the Ingress."
                )),
            );
        }
        let service = self.snapshot.get("", "Service", namespace, service_name)?;
        let (field, wanted) = if port["name"].is_string() {
            ("name", &port["name"])
        } else {
            ("port", &port["number"])
        };
        let ports = items(&service["spec"]["ports"]);
        let has_port = ports.iter().any(|port| port[field] == *wanted);
        // An alias leads to another server, and needs no ports.
        if has_port || ports.is_empty() || wanted.is_null() {
            return None;
        }
        let wanted = wanted
            .as_str()
            .map_or_else(|| wanted.to_string(), str::to_owned);
        let known: Vec<String> = ports
            .iter()
            .take(MAX_LISTED_PORTS)
            .map(|port| match port["name"].as_str() {
                Some(name) => format!("`{}` (`{name}`)", port["port"]),
                None => format!("`{}`", port["port"]),
            })
            .collect();
        Some(
            Draft::new(
                Problem::WrongPort,
                Severity::Critical,
                subject,
                format!("sends requests to a wrong port of the Service {service_name}"),
                format!(
                    "{requests} fail, because the Service `{service_name}` has no port `{wanted}`. \
                     It has {}.",
                    list(&known)
                ),
            )
            .cause(format!("{service_name}:{wanted}"))
            .step_at(
                "Set the port in the Ingress to a port of the Service.",
                ObjectRef::of(service)?,
            )
            .field(service, "spec.ports", &service["spec"]["ports"]),
        )
    }

    fn missing_tls(&self, ingress: &'a Value, secret: &str) -> Option<Draft> {
        let namespace = namespace(ingress);
        self.snapshot
            .is_missing("", "Secret", namespace, secret)
            .then_some(())?;
        Some(
            Draft::new(
                Problem::BrokenIngress,
                Severity::Warning,
                ObjectRef::of(ingress)?,
                format!("has no certificate: the Secret {secret} does not exist"),
                format!(
                    "The Ingress reads its certificate from the Secret `{secret}`, but the \
                     namespace `{namespace}` does not contain it. Browsers then show a warning, or \
                     they refuse the connection."
                ),
            )
            .cause(secret)
            .field(ingress, "spec.tls[].secretName", &secret.into())
            .step(
                "If cert-manager creates the certificate, check the state of its Certificate \
                 object.",
            )
            .step(format!(
                "Otherwise, create the Secret `{secret}` with the certificate and its key."
            )),
        )
    }

    fn missing_class(&self, ingress: &'a Value) -> Option<Draft> {
        let class = ingress["spec"]["ingressClassName"].as_str()?;
        self.snapshot
            .is_missing(NETWORK_GROUP, "IngressClass", "", class)
            .then_some(())?;
        let classes = self.snapshot.of_kind(NETWORK_GROUP, "IngressClass");
        let known: Vec<String> = classes
            .iter()
            .take(MAX_LISTED_PORTS)
            .map(|class| format!("`{}`", name(class)))
            .collect();
        let hint = if known.is_empty() {
            "The cluster has no IngressClass, so an Ingress controller is probably missing."
                .to_owned()
        } else {
            format!("The cluster has {}.", list(&known))
        };
        Some(
            Draft::new(
                Problem::BrokenIngress,
                Severity::Critical,
                ObjectRef::of(ingress)?,
                format!("has no controller: the IngressClass {class} does not exist"),
                format!(
                    "The IngressClass `{class}` selects the program that serves the Ingress, and no \
                     such class exists. {hint}"
                ),
            )
            .cause(class)
            .field(
                ingress,
                "spec.ingressClassName",
                &ingress["spec"]["ingressClassName"],
            )
            .step("Set `ingressClassName` to a class of the cluster.")
            .step("Or install the Ingress controller that belongs to the class."),
        )
    }
}

/// Finds the ports of a Service that no pod offers.
fn wrong_ports(service: &Value, pods: &[&Value]) -> Vec<Draft> {
    let spec = &service["spec"];
    // A Service without an address only gives names to pods, and ignores the ports.
    if spec["clusterIP"] == "None" {
        return Vec::new();
    }
    items(&spec["ports"])
        .iter()
        .filter_map(|port| wrong_port(service, port, pods))
        .collect()
}

fn wrong_port(service: &Value, port: &Value, pods: &[&Value]) -> Option<Draft> {
    let target = match &port["targetPort"] {
        Value::Null => &port["port"],
        target => target,
    };
    let containers = || {
        pods.iter()
            .flat_map(|pod| long_running_containers(&pod["spec"]))
    };
    let ports = || containers().flat_map(|container| items(&container["ports"]));
    let field = if target.is_string() {
        "name"
    } else {
        "containerPort"
    };
    if ports().any(|port| port[field] == *target) {
        return None;
    }
    // Kubernetes does not require a container to list its ports. The absence means
    // something only if every container has a list.
    let has_lists = containers().all(|container| !items(&container["ports"]).is_empty());
    if !target.is_string() && !has_lists {
        return None;
    }
    let mut known: Vec<String> = ports()
        .map(|port| match port["name"].as_str() {
            Some(name) => format!("`{}` (`{name}`)", port["containerPort"]),
            None => format!("`{}`", port["containerPort"]),
        })
        .collect();
    known.sort_unstable();
    known.dedup();
    known.truncate(MAX_LISTED_PORTS);
    let known = if known.is_empty() {
        "The containers list no ports.".to_owned()
    } else {
        format!("The containers list {}.", list(&known))
    };
    let target = match target {
        Value::String(name) => name.clone(),
        number => number.to_string(),
    };
    let number = &port["port"];
    let draft = |severity, explanation: String| {
        Some(
            Draft::new(
                Problem::WrongPort,
                severity,
                ObjectRef::of(service)?,
                format!("sends requests to the port {target}, which its pods do not offer"),
                explanation,
            )
            .cause(&target)
            .field(service, "spec.ports", &service["spec"]["ports"]),
        )
    };
    if field == "name" {
        // The cluster looks up the name in the list, so the failure is certain.
        draft(
            Severity::Critical,
            format!(
                "The port `{number}` of the Service leads to a container port with the name \
                 `{target}`, and no container has such a port. {known}"
            ),
        )
        .map(|draft| draft.step("Set `targetPort` to the name or the number of a container port."))
    } else {
        draft(
            Severity::Warning,
            format!(
                "The port `{number}` of the Service leads to the container port `{target}`. {known} \
                 The most likely cause is a wrong `targetPort`."
            ),
        )
        .map(|draft| {
            draft
                .step("Compare `targetPort` with the port in the log of the program.")
                .step("If the program uses the port, add it to `ports` of the container.")
        })
    }
}
