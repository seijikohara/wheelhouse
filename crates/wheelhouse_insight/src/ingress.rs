//! The parts of an Ingress that point to other objects.

use serde_json::Value;

use crate::object::{items, text};

/// The AWS load balancer controller reads this backend from an annotation. The
/// name of the Service then belongs to an action, and no Service exists.
const ANNOTATION_PORT: &str = "use-annotation";

/// A Service that receives requests from an Ingress.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Backend<'a> {
    /// The host of the rule. An empty text means every host.
    pub host: &'a str,
    /// The path of the rule. The default backend has an empty path.
    pub path: &'a str,
    pub service: &'a str,
    /// The object with the name or the number of the port.
    pub port: &'a Value,
}

/// Returns the Services in the rules and in the default backend.
pub(crate) fn backends(ingress: &Value) -> impl Iterator<Item = Backend<'_>> {
    let spec = &ingress["spec"];
    let rules = items(&spec["rules"]).iter().flat_map(|rule| {
        items(&rule["http"]["paths"])
            .iter()
            .map(|path| (text(&rule["host"]), text(&path["path"]), &path["backend"]))
    });
    std::iter::once(("", "", &spec["defaultBackend"]))
        .chain(rules)
        .map(|(host, path, backend)| Backend {
            host,
            path,
            service: text(&backend["service"]["name"]),
            port: &backend["service"]["port"],
        })
        .filter(|backend| !backend.service.is_empty() && backend.port["name"] != ANNOTATION_PORT)
}

/// Returns the names of the Secrets with the certificates of an Ingress.
pub(crate) fn tls_secrets(ingress: &Value) -> impl Iterator<Item = &str> {
    items(&ingress["spec"]["tls"])
        .iter()
        .map(|tls| text(&tls["secretName"]))
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_backends_of_annotations_are_not_services() {
        let service = |name: &str, port: Value| json!({"service": {"name": name, "port": port}});
        let ingress = json!({"spec": {
            "defaultBackend": service("fallback", json!({"number": 80})),
            "rules": [
                {"host": "a.example.com", "http": {"paths": [
                    {"path": "/", "backend": service("web", json!({"name": "http"}))},
                    {"path": "/*", "backend": service("ssl-redirect", json!({"name": "use-annotation"}))},
                    {"path": "/files", "backend": {"resource": {"kind": "Bucket", "name": "a"}}},
                ]}},
                {"host": "b.example.com"},
            ],
        }});
        let found: Vec<_> = backends(&ingress)
            .map(|backend| (backend.host, backend.path, backend.service))
            .collect();
        assert_eq!(found, [("", "", "fallback"), ("a.example.com", "/", "web")]);
    }
}
