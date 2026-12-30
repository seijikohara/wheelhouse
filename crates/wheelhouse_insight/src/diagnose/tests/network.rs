//! Services and Ingresses.

use super::*;

fn service(spec: Value) -> Value {
    object(
        "v1",
        "Service",
        "web",
        with(
            json!({"spec": {"selector": {"app": "api"}, "ports": [{"port": 80}]}}),
            json!({"spec": spec}),
        ),
    )
}

/// Creates a ready pod whose container lists a port.
fn listening_pod() -> Value {
    let mut pod = pod("api-1-a");
    pod["spec"]["containers"][0]["ports"] = json!([{"name": "http", "containerPort": 8080}]);
    pod
}

#[test]
fn a_service_without_pods() {
    let finding = only(findings_of([
        service(json!({"selector": {"app": "apy"}})),
        pod("api-1-a"),
    ]));
    assert_eq!(finding.problem, Problem::NoMatchingPods);
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(finding.title, "web has no pods behind it");
    assert!(finding.explanation.contains("pods with `app=apy`"));

    // The workload has another label with the same key and value.
    let selector = json!({"selector": {"app": "api", "tier": "front"}});
    let finding = only(findings_of([service(selector), pod("api-1-a")]));
    assert!(
        finding
            .explanation
            .ends_with("a wrong label, because the Deployment `api` has no label `tier`."),
        "{}",
        finding.explanation
    );
    assert_eq!(finding.next_steps[0].object.as_ref().unwrap().name, "api");
}

#[test]
fn services_that_need_no_pods() {
    // The pods can come later, because a workload has the labels.
    assert_healthy(&findings_of([service(json!({}))]));
    let mut off = deployment();
    off[0]["spec"]["replicas"] = 0.into();
    off.push(service(json!({})));
    assert_healthy(&findings(&off));
    // Another program sets the addresses, or the Service is an alias.
    assert_healthy(&findings(&[service(json!({"selector": null}))]));
    let alias = json!({"type": "ExternalName", "externalName": "example.com"});
    assert_healthy(&findings(&[service(alias)]));
}

#[test]
fn a_service_with_a_wrong_port() {
    let ports = |target: Value| json!({"ports": [{"port": 80, "targetPort": target}]});
    let named = only(findings_of([service(ports("web".into())), listening_pod()]));
    assert_eq!(named.problem, Problem::WrongPort);
    assert_eq!(named.severity, Severity::Critical);
    assert!(
        named
            .explanation
            .ends_with("The containers list `8080` (`http`).")
    );

    let number = only(findings_of([service(ports(3000.into())), listening_pod()]));
    assert_eq!(
        number.severity,
        Severity::Warning,
        "the list is only information"
    );
    assert!(
        number
            .explanation
            .contains("The most likely cause is a wrong `targetPort`")
    );

    for (spec, pod) in [
        (ports("http".into()), listening_pod()),
        (ports(8080.into()), listening_pod()),
        // Without a target, the target is the port itself.
        (json!({"ports": [{"port": 8080}]}), listening_pod()),
        // The container does not list its ports.
        (ports(3000.into()), pod("api-1-a")),
        // The requests go directly to the pods.
        (
            with(ports(3000.into()), json!({"clusterIP": "None"})),
            listening_pod(),
        ),
    ] {
        assert_healthy(&findings_of([service(spec), pod]));
    }
}

#[test]
fn a_service_belongs_to_the_finding_about_its_pods() {
    let broken = waiting_pod("api-1-a", "ErrImagePull", "");
    let finding = only(findings_of([service(json!({})), broken]));
    assert_eq!(finding.problem, Problem::ImagePull);
    assert_eq!(names(&finding.affected), ["api-1-a", "web"]);
}

fn ingress(spec: Value) -> Value {
    object(
        "networking.k8s.io/v1",
        "Ingress",
        "shop",
        json!({"spec": spec}),
    )
}

fn route(service: &str, port: Value) -> Value {
    let backend = json!({"service": {"name": service, "port": port}});
    let path = json!({"path": "/api", "backend": backend});
    json!({"rules": [{"host": "shop.example", "http": {"paths": [path]}}]})
}

#[test]
fn an_ingress_with_a_service_that_does_not_exist() {
    let route = route("webs", json!({"number": 80}));
    let finding = only(findings_of([
        ingress(route),
        service(json!({})),
        pod("api-1-a"),
    ]));
    assert_eq!(finding.problem, Problem::BrokenIngress);
    assert_eq!(
        finding.title,
        "shop sends requests to the Service webs, which does not exist"
    );
    assert!(
        finding
            .explanation
            .starts_with("Requests for `shop.example/api` fail")
    );
    assert!(finding.explanation.contains("because `web` exists"));
}

#[test]
fn an_ingress_with_a_port_that_the_service_does_not_have() {
    let service = service(json!({"ports": [{"port": 80, "name": "http"}]}));
    let findings_with =
        |port: Value| findings_of([ingress(route("web", port)), service.clone(), pod("api-1-a")]);
    for port in [json!({"number": 8080}), json!({"name": "web"})] {
        let finding = only(findings_with(port));
        assert_eq!(finding.problem, Problem::WrongPort);
        assert!(finding.explanation.ends_with("It has `80` (`http`)."));
    }
    assert_healthy(&findings_with(json!({"number": 80})));
    assert_healthy(&findings_with(json!({"name": "http"})));
}

#[test]
fn an_ingress_makes_a_service_without_pods_urgent() {
    let objects = [
        ingress(route("web", json!({"number": 80}))),
        service(json!({"selector": {"app": "gone"}})),
    ];
    let finding = only(findings(&objects));
    assert_eq!(finding.problem, Problem::NoMatchingPods);
    assert_eq!(finding.severity, Severity::Critical);
}

#[test]
fn an_ingress_with_a_certificate_that_does_not_exist() {
    let ingress = ingress(json!({"tls": [{"hosts": ["shop.example"], "secretName": "shop-tls"}]}));
    let finding = only(findings(std::slice::from_ref(&ingress)));
    assert_eq!(
        finding.title,
        "shop has no certificate: the Secret shop-tls does not exist"
    );
    assert_eq!(finding.severity, Severity::Warning);
    let secret = object(
        "v1",
        "Secret",
        "shop-tls",
        json!({"type": "kubernetes.io/tls"}),
    );
    assert_healthy(&findings(&[ingress, secret]));
}

#[test]
fn an_ingress_with_a_class_that_does_not_exist() {
    let ingress = ingress(json!({"ingressClassName": "nginx"}));
    let class = |name: &str| global("networking.k8s.io/v1", "IngressClass", name, json!({}));
    let finding = only(findings(&[ingress.clone(), class("traefik")]));
    assert_eq!(
        finding.title,
        "shop has no controller: the IngressClass nginx does not exist"
    );
    assert!(finding.explanation.ends_with("The cluster has `traefik`."));
    let finding = only(findings(std::slice::from_ref(&ingress)));
    assert!(finding.explanation.contains("no IngressClass"));
    assert_healthy(&findings(&[ingress, class("nginx")]));
}
