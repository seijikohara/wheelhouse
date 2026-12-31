//! The most important facts of an object.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative,
};
use jiff::Timestamp;
use serde_json::Value;
use wheelhouse_core::{NodeUsage, Object, ObjectKey, ObjectRef};
use wheelhouse_insight::{self as insight, Finding, RelationKind, Target};

use super::{DetailsPanel, kind_id};
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterModel, Destination, DetailTab, KindId,
        kinds::{items, text, to_insight},
        schedule::next_start,
    },
    theme::{BODY, CAPTION, severity_color},
    ui::elements::{
        banner, caption, code, copy, disclosure, heading, icon_button, load_bar, prose, state_shape,
    },
};

/// `kubectl apply` keeps a copy of the object here. The copy of a secret contains its
/// values.
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
/// The width of the names of the facts.
const NAME_WIDTH: f32 = 112.;
/// The number of pods or jobs that the overview shows at first.
const LINK_LIMIT: usize = 8;

/// A part of the overview.
pub(super) fn section(title: impl Into<SharedString>, content: impl IntoElement) -> Div {
    v_flex().gap_2().child(heading(title)).child(content)
}

/// Shows a name with its value.
pub(super) fn fact(name: &'static str, value: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .items_start()
        .gap_3()
        .text_size(BODY)
        .line_height(relative(1.45))
        .child(
            div()
                .flex_none()
                .w(px(NAME_WIDTH))
                .text_color(cx.theme().muted_foreground)
                .child(name),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// Returns a fact with a text, if the object has the value.
fn text_fact(name: &'static str, value: &str, cx: &App) -> Option<AnyElement> {
    (!value.is_empty()).then(|| fact(name, value.to_owned(), cx).into_any_element())
}

/// Shows the name of an object. A click opens its details.
pub fn object_link(
    id: impl Into<gpui_kit::ElementId>,
    object: Option<ObjectRef>,
    label: impl Into<SharedString>,
    model: &Entity<ClusterModel>,
    cx: &App,
) -> AnyElement {
    let label = label.into();
    let Some(object) = object else {
        return div().text_size(BODY).child(label).into_any_element();
    };
    let model = model.clone();
    let color = cx.theme().link;
    div()
        .id(id)
        .test_support()
        .role(Role::Link)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .max_w_full()
        .min_h_6()
        .py_0p5()
        // The area for a click is larger than the line of the text.
        .my(px(-2.))
        .truncate()
        .text_size(BODY)
        .text_color(color)
        .cursor_pointer()
        .hover(|this| this.underline())
        .focus_visible(|this| this.underline())
        .child(label)
        .on_click(move |_, _, cx| {
            model.update(cx, |model, cx| {
                model.show(Destination::Object(object.clone(), DetailTab::Overview), cx);
            });
        })
        .into_any_element()
}

impl DetailsPanel {
    /// Returns a reference to an object in the namespace of the present one.
    pub(super) fn reference(
        &self,
        group: &str,
        kind: &str,
        namespace: Option<&str>,
        name: &str,
        cx: &App,
    ) -> Option<ObjectRef> {
        let resource = self.model.read(cx).resource(&KindId::new(group, kind))?;
        Some(ObjectRef::new(resource.resource.clone(), namespace, name))
    }

    pub(super) fn render_overview(
        &self,
        object: &Arc<Object>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let json = object.json();
        let id = kind_id(object);
        let mut parts: Vec<AnyElement> = Vec::new();
        parts.extend(self.render_findings(cx));
        let facts = self.render_facts(&id, object, cx);
        if !facts.is_empty() {
            parts.push(v_flex().gap_1p5().children(facts).into_any_element());
        }
        match (id.group.as_str(), id.kind.as_str()) {
            ("networking.k8s.io", "Ingress") => {
                parts.push(section("Rules", self.render_rules(json, cx)).into_any_element());
            }
            ("", "Service") | ("apps", _) | ("batch", "Job") => {
                parts.extend(self.render_pods(object, cx));
            }
            ("batch", "CronJob") => parts.extend(self.render_jobs(object, cx)),
            ("", "Node") => {
                parts.extend(self.render_node(object, cx));
                parts.extend(self.render_history(object, cx));
            }
            ("", "Pod") => parts.extend(self.render_history(object, cx)),
            _ => {}
        }
        parts.extend(self.render_values(object, cx));
        parts.extend(self.render_containers(object, cx));
        parts.extend(self.render_conditions(json, cx));
        parts.extend(self.render_labels("Labels", "/metadata/labels", json, cx));
        parts.extend(self.render_labels("Annotations", "/metadata/annotations", json, cx));
        v_flex()
            .gap_6()
            .px_4()
            .py_4()
            .children(parts)
            .into_any_element()
    }

    /// Shows the problems of the object.
    fn render_findings(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let this = to_insight(&self.object);
        let model = self.model.read(cx);
        let findings: Vec<Arc<Finding>> = model
            .insight()
            .findings()
            .filter(|finding| finding.subject == this || finding.affected.contains(&this))
            .cloned()
            .collect();
        findings
            .into_iter()
            .enumerate()
            .map(|(index, finding)| {
                let model = self.model.clone();
                banner(
                    IconName::TriangleAlert,
                    severity_color(finding.severity, cx),
                    v_flex()
                        .items_start()
                        .gap_1()
                        .child(div().font_medium().child(prose(&finding.title, cx)))
                        .child(prose(&finding.explanation, cx))
                        .child(
                            Button::new(("show-finding", index))
                                .link()
                                .small()
                                .p_0()
                                .label("Show the solution")
                                .on_click(move |_, _, cx| {
                                    model.update(cx, |model, cx| {
                                        model.show(Destination::Attention, cx);
                                    });
                                }),
                        ),
                    cx,
                )
                .into_any_element()
            })
            .collect()
    }

    /// Returns the facts of each type in the order of their importance.
    fn render_facts(
        &self,
        id: &KindId,
        object: &Object,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let json = object.json();
        let namespace = object.namespace();
        let mut facts: Vec<Option<AnyElement>> = Vec::new();
        let number = |pointer: &str| json.pointer(pointer).and_then(Value::as_i64);
        match id.kind.as_str() {
            "Pod" => {
                let node = text(json, "/spec/nodeName");
                let link = self.reference("", "Node", None, node, cx);
                if !node.is_empty() {
                    let link = object_link("node", link, node.to_owned(), &self.model, cx);
                    facts.push(Some(fact("Node", link, cx).into_any_element()));
                }
                facts.push(text_fact("Address", text(json, "/status/podIP"), cx));
                facts.push(text_fact("Quality", text(json, "/status/qosClass"), cx));
                facts.push(text_fact(
                    "Service account",
                    text(json, "/spec/serviceAccountName"),
                    cx,
                ));
            }
            "Deployment" | "StatefulSet" | "ReplicaSet" | "DaemonSet" => {
                facts.push(Some(render_replicas(json, cx).into_any_element()));
                let strategy = match text(json, "/spec/strategy/type") {
                    "" => text(json, "/spec/updateStrategy/type"),
                    strategy => strategy,
                };
                facts.push(text_fact("Update", update_name(strategy), cx));
            }
            "Service" => {
                facts.push(text_fact("Type", text(json, "/spec/type"), cx));
                facts.push(text_fact("Address", text(json, "/spec/clusterIP"), cx));
                facts.push(text_fact("Outside", &outside_addresses(json), cx));
                facts.push(text_fact("Ports", &service_ports(json), cx));
                facts.push(text_fact("Selects", &selector(json, "/spec/selector"), cx));
            }
            "Ingress" => {
                facts.push(text_fact("Class", text(json, "/spec/ingressClassName"), cx));
                facts.push(text_fact("Outside", &outside_addresses(json), cx));
            }
            "PersistentVolumeClaim" => {
                let capacity = match text(json, "/status/capacity/storage") {
                    "" => format!(
                        "{} requested",
                        text(json, "/spec/resources/requests/storage")
                    ),
                    capacity => capacity.to_owned(),
                };
                facts.push(text_fact("Capacity", &capacity, cx));
                facts.push(text_fact("Class", text(json, "/spec/storageClassName"), cx));
                let volume = text(json, "/spec/volumeName");
                facts.push(text_fact("Volume", volume, cx));
                let modes = items(json, "/spec/accessModes").iter();
                let modes: Vec<&str> = modes.filter_map(Value::as_str).collect();
                facts.push(text_fact("Access", &modes.join(", "), cx));
            }
            "CronJob" => {
                let schedule = text(json, "/spec/schedule");
                let zone = json.pointer("/spec/timeZone").and_then(Value::as_str);
                let schedule_text = match zone {
                    Some(zone) => format!("{schedule} ({zone})"),
                    None => format!("{schedule} (UTC)"),
                };
                facts.push(Some(
                    fact("Schedule", code(schedule_text, cx), cx).into_any_element(),
                ));
                let is_off = json.pointer("/spec/suspend") == Some(&Value::Bool(true));
                let next = if is_off {
                    "Never, because the CronJob is suspended".to_owned()
                } else {
                    next_start(schedule, zone, Timestamp::now())
                        .map(|time| format::date_time(time.timestamp()))
                        .unwrap_or_default()
                };
                facts.push(text_fact("Next start", &next, cx));
                facts.push(time_fact(
                    "Last start",
                    text(json, "/status/lastScheduleTime"),
                    cx,
                ));
                facts.push(time_fact(
                    "Last success",
                    text(json, "/status/lastSuccessfulTime"),
                    cx,
                ));
            }
            "Job" => {
                let wanted = number("/spec/completions").unwrap_or(1);
                let done = number("/status/succeeded").unwrap_or(0);
                facts.push(text_fact("Complete", &format!("{done} of {wanted}"), cx));
                let failed = number("/status/failed").unwrap_or(0);
                if failed > 0 {
                    facts.push(text_fact(
                        "Failed",
                        &format::count(failed as usize, "pod"),
                        cx,
                    ));
                }
                facts.push(time_fact("Started", text(json, "/status/startTime"), cx));
                facts.push(time_fact(
                    "Finished",
                    text(json, "/status/completionTime"),
                    cx,
                ));
            }
            "HorizontalPodAutoscaler" => {
                let (low, high) = (number("/spec/minReplicas"), number("/spec/maxReplicas"));
                let range = format!("{} to {}", low.unwrap_or(1), high.unwrap_or(0));
                facts.push(text_fact("Pods", &range, cx));
                let current = number("/status/currentReplicas").unwrap_or(0);
                facts.push(text_fact(
                    "Now",
                    &format::count(current as usize, "pod"),
                    cx,
                ));
                let (kind, name) = (
                    text(json, "/spec/scaleTargetRef/kind"),
                    text(json, "/spec/scaleTargetRef/name"),
                );
                let link = self.reference("apps", kind, namespace, name, cx);
                let link = object_link("target", link, format!("{kind} {name}"), &self.model, cx);
                facts.push(Some(fact("Changes", link, cx).into_any_element()));
            }
            _ => {}
        }
        for (index, owner) in object.owners().into_iter().enumerate() {
            let label = format!("{} {}", owner.kind, owner.name);
            let group = owner
                .api_version
                .split_once('/')
                .map_or("", |(group, _)| group);
            let link = self.reference(group, &owner.kind, namespace, &owner.name, cx);
            let link = object_link(("owner", index), link, label, &self.model, cx);
            facts.push(Some(fact("Belongs to", link, cx).into_any_element()));
        }
        if let Some(time) = object.created_at() {
            let now = Timestamp::now();
            let text = format!("{} ({})", format::ago(time, now), format::date_time(time));
            facts.push(text_fact("Created", &text, cx));
        }
        facts.into_iter().flatten().collect()
    }

    /// Shows objects with their states. A click opens an object.
    fn render_links(
        &self,
        title: &'static str,
        objects: Vec<ObjectRef>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if objects.is_empty() {
            return None;
        }
        let now = Timestamp::now();
        let is_open = self.is_open(title);
        let count = objects.len();
        let limit = if is_open { count } else { LINK_LIMIT };
        let model = self.model.read(cx);
        let rows: Vec<Div> = objects
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(index, object)| {
                let id = KindId::of(&object.resource);
                let summary = model.summary(&id, &object.key, now);
                let name = object.name().to_owned();
                let link = object_link(
                    SharedString::from(format!("{title}-{index}")),
                    Some(object),
                    name,
                    &self.model,
                    cx,
                );
                h_flex()
                    .gap_3()
                    .child(div().flex_1().min_w_0().overflow_hidden().child(link))
                    .children(summary.map(|summary| {
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .text_color(crate::theme::health_color(summary.health, cx))
                            .child(state_shape(summary.health, cx))
                            .child(summary.text)
                    }))
            })
            .collect();
        let part = SharedString::from(title);
        let more = (count > limit).then(|| {
            Button::new("show-more")
                .ghost()
                .small()
                .label(format!("Show all {count}"))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&part, cx)))
        });
        let list = v_flex().text_size(BODY).children(rows).children(more);
        Some(section(format!("{title} ({count})"), list).into_any_element())
    }

    /// Returns the objects of a type that a relation connects with the object.
    fn related(
        &self,
        kind: &str,
        is_related: fn(RelationKind) -> bool,
        cx: &App,
    ) -> Vec<ObjectRef> {
        let model = self.model.read(cx);
        let relations = model.insight().relations();
        let this = to_insight(&self.object);
        let targets = |from: &insight::ObjectRef| -> Vec<insight::ObjectRef> {
            relations
                .iter()
                .filter(|relation| {
                    relation.from == *from
                        && is_related(relation.kind)
                        && relation.target != Target::Missing
                })
                .map(|relation| relation.to.clone())
                .collect()
        };
        let mut found: Vec<insight::ObjectRef> = Vec::new();
        for target in targets(&this) {
            if target.kind == kind {
                found.push(target);
            } else if target.kind == "ReplicaSet" {
                // The pods of a Deployment belong to its ReplicaSets.
                found.extend(
                    targets(&target)
                        .into_iter()
                        .filter(|target| target.kind == kind),
                );
            }
        }
        found.sort();
        found.dedup();
        found
            .iter()
            .filter_map(|object| model.resolve(object))
            .collect()
    }

    fn render_pods(&self, _: &Object, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pods = self.related(
            "Pod",
            |kind| matches!(kind, RelationKind::Owns | RelationKind::Selects),
            cx,
        );
        self.render_links("Pods", pods, cx)
    }

    fn render_jobs(&self, _: &Object, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut jobs = self.related("Job", |kind| kind == RelationKind::Owns, cx);
        let model = self.model.read(cx);
        // The newest job is the first.
        jobs.sort_by_key(|job| {
            let id = KindId::of(&job.resource);
            let created_at = model.object(&id, &job.key).and_then(|job| job.created_at());
            std::cmp::Reverse(created_at)
        });
        self.render_links("Jobs", jobs, cx)
    }

    /// Shows the use of a node.
    fn render_node(&self, node: &Object, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let model = self.model.read(cx);
        let key = ObjectKey {
            namespace: None,
            name: node.name().to_owned(),
        };
        let pods = model.objects(&KindId::new("", "Pod")).iter();
        let usage = NodeUsage::new(node, pods.map(AsRef::as_ref), model.usage().nodes.get(&key));
        let used = usage.used.unwrap_or_default();
        let amount = |name, used: Option<u64>, capacity: Option<u64>, print: fn(u64) -> String| {
            let (used, capacity) = (used?, capacity?);
            let text = format!("{} of {}", print(used), print(capacity));
            let content = v_flex()
                .gap_1()
                .child(text)
                .child(load_bar(used, None, Some(capacity), cx).w_full());
            Some(fact(name, content, cx).into_any_element())
        };
        let json = node.json();
        let pod_capacity = usage.pod_capacity.unwrap_or(0);
        let taints = items(json, "/spec/taints")
            .iter()
            .map(|taint| format!("{}:{}", text(taint, "/key"), text(taint, "/effect")));
        let taints: Vec<String> = taints.collect();
        let facts = [
            amount(
                "CPU",
                used.cpu_millis,
                usage.capacity.cpu_millis,
                format::cpu,
            ),
            amount(
                "Memory",
                used.memory_bytes,
                usage.capacity.memory_bytes,
                format::bytes,
            ),
            // The app knows only the pods in the selected namespaces.
            text_fact("Pods", &format!("At most {pod_capacity}"), cx),
            text_fact(
                "Kubernetes",
                text(json, "/status/nodeInfo/kubeletVersion"),
                cx,
            ),
            text_fact("System", text(json, "/status/nodeInfo/osImage"), cx),
            text_fact("Processor", text(json, "/status/nodeInfo/architecture"), cx),
            text_fact("Refuses pods", &taints.join(", "), cx),
        ];
        let facts = v_flex().gap_1p5().children(facts.into_iter().flatten());
        vec![section("Capacity", facts).into_any_element()]
    }

    /// Shows which address leads to which service.
    fn render_rules(&self, ingress: &Value, cx: &mut Context<Self>) -> AnyElement {
        let namespace = self.object.namespace();
        let mut rows = Vec::new();
        for rule in items(ingress, "/spec/rules") {
            let host = match text(rule, "/host") {
                "" => "All hosts",
                host => host,
            };
            for route in items(rule, "/http/paths") {
                let service = text(route, "/backend/service/name");
                let port = &route["backend"]["service"]["port"];
                let port = match port["number"].as_u64() {
                    Some(number) => number.to_string(),
                    None => text(port, "/name").to_owned(),
                };
                let address = format!("{host}{}", text(route, "/path"));
                let link = self.reference("", "Service", namespace, service, cx);
                let id = ("route", rows.len());
                rows.push(
                    v_flex()
                        .py_1p5()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(code(address, cx).text_size(CAPTION))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(caption("to", cx))
                                .child(object_link(
                                    id,
                                    link,
                                    format!("{service}:{port}"),
                                    &self.model,
                                    cx,
                                )),
                        ),
                );
            }
        }
        v_flex().children(rows).into_any_element()
    }

    fn render_conditions(&self, json: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let conditions = items(json, "/status/conditions");
        if conditions.is_empty() {
            return None;
        }
        let now = Timestamp::now();
        let rows = conditions.iter().map(|condition| {
            let status = text(condition, "/status");
            let time = text(condition, "/lastTransitionTime").parse().ok();
            let reason = text(condition, "/reason");
            let message = text(condition, "/message");
            v_flex()
                .py_1p5()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_size(BODY)
                .line_height(relative(1.45))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(text(condition, "/type").to_owned()),
                        )
                        .child(
                            div()
                                .when(status != "True", |this| {
                                    this.text_color(cx.theme().muted_foreground)
                                })
                                .child(match status {
                                    "True" => "Yes",
                                    "False" => "No",
                                    _ => "Unknown",
                                }),
                        )
                        .children(time.map(|time: Timestamp| {
                            caption(format::age(Some(time), now), cx)
                                .w_12()
                                .text_right()
                        })),
                )
                .when(!reason.is_empty() || !message.is_empty(), |this| {
                    let text = match (reason, message) {
                        (reason, "") => reason.to_owned(),
                        ("", message) => message.to_owned(),
                        (reason, message) => format!("{reason}: {message}"),
                    };
                    this.child(caption(text, cx))
                })
        });
        Some(section("Conditions", v_flex().children(rows)).into_any_element())
    }

    fn render_labels(
        &self,
        title: &'static str,
        pointer: &str,
        json: &Value,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let values: Vec<_> = json
            .pointer(pointer)
            .and_then(Value::as_object)?
            .iter()
            .filter(|(key, _)| *key != LAST_APPLIED)
            .collect();
        if values.is_empty() {
            return None;
        }
        let is_open = self.is_open(title);
        let part = SharedString::from(title);
        let rows = values
            .iter()
            .enumerate()
            .filter(|_| is_open)
            .map(|(index, (key, value))| {
                let line = format!("{key}={}", value.as_str().unwrap_or_default());
                let copied = line.clone();
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        code(line, cx)
                            .flex_1()
                            .min_w_0()
                            .pt_1()
                            .text_size(CAPTION)
                            .line_clamp(4),
                    )
                    .child(
                        icon_button(
                            SharedString::from(format!("copy-{title}-{index}")),
                            IconName::Copy,
                            "Copy",
                        )
                        .xsmall()
                        .on_click(move |_, window, cx| {
                            copy(copied.clone(), "the value", window, cx)
                        }),
                    )
            });
        Some(
            v_flex()
                .gap_1()
                .child(
                    disclosure(title, is_open, cx)
                        .child(div().font_semibold().child(title))
                        .child(caption(format::digits(values.len()), cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&part, cx))),
                )
                .child(v_flex().pl_6().children(rows))
                .into_any_element(),
        )
    }
}

/// Shows the progress of a workload.
fn render_replicas(json: &Value, cx: &App) -> Div {
    let number = |pointer: &str| json.pointer(pointer).and_then(Value::as_u64);
    let wanted = number("/spec/replicas")
        .or_else(|| number("/status/desiredNumberScheduled"))
        .unwrap_or(0);
    let ready = number("/status/readyReplicas")
        .or_else(|| number("/status/numberReady"))
        .unwrap_or(0);
    let updated = number("/status/updatedReplicas")
        .or_else(|| number("/status/updatedNumberScheduled"))
        .unwrap_or(wanted);
    let mut content = v_flex()
        .gap_1()
        .child(format!("{ready} of {wanted} ready"))
        .child(load_bar(ready, None, Some(wanted), cx).w_full());
    if updated < wanted {
        content = content.child(caption(
            format!("The update has reached {updated} of {wanted}"),
            cx,
        ));
    }
    fact("Pods", content, cx)
}

/// Explains how a workload replaces its pods.
fn update_name(strategy: &str) -> &'static str {
    match strategy {
        "RollingUpdate" => "Replaces the pods one after another",
        "Recreate" => "Stops all pods before it starts new ones",
        "OnDelete" => "Replaces a pod after somebody deletes it",
        _ => "",
    }
}

fn time_fact(name: &'static str, time: &str, cx: &App) -> Option<AnyElement> {
    let time: Timestamp = time.parse().ok()?;
    let text = format!(
        "{} ({})",
        format::ago(time, Timestamp::now()),
        format::date_time(time)
    );
    text_fact(name, &text, cx)
}

/// Returns the addresses that a load balancer offers.
fn outside_addresses(json: &Value) -> String {
    let addresses = items(json, "/status/loadBalancer/ingress").iter();
    let addresses: Vec<&str> = addresses
        .map(|address| match text(address, "/hostname") {
            "" => text(address, "/ip"),
            name => name,
        })
        .collect();
    addresses.join(", ")
}

/// Returns the ports, such as "http 80 to 8080".
fn service_ports(json: &Value) -> String {
    let ports = items(json, "/spec/ports").iter().map(|port| {
        let target = match &port["targetPort"] {
            Value::String(name) => name.clone(),
            Value::Null => port["port"].to_string(),
            number => number.to_string(),
        };
        let name = text(port, "/name");
        format!("{name} {} to {target}", port["port"])
            .trim()
            .to_owned()
    });
    ports.collect::<Vec<_>>().join(", ")
}

/// Returns a selector in the notation of `kubectl`.
fn selector(json: &Value, pointer: &str) -> String {
    let labels = json.pointer(pointer).and_then(Value::as_object);
    let labels = labels.into_iter().flatten();
    let labels = labels.map(|(key, value)| format!("{key}={}", value.as_str().unwrap_or_default()));
    labels.collect::<Vec<_>>().join(", ")
}
