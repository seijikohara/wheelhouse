//! The containers of a pod, or of the pods that a workload creates.

use gpui_kit::{
    AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, Styled as _,
    component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex},
    div,
    prelude::FluentBuilder as _,
    relative, text,
};
use jiff::Timestamp;
use serde_json::Value;
use wheelhouse_core::{ContainerUsage, Object, PodUsage};
use wheelhouse_insight::Health;

use super::{
    DetailsPanel,
    overview::{object_link, section},
};
use crate::{
    format,
    model::kinds::{items, text},
    theme::{BODY, CAPTION, health_color},
    ui::elements::{Fact, caption, code, fact, facts, load_bar, state_shape, used_amount},
};

/// The state of a container in words.
struct ContainerState {
    text: String,
    health: Health,
    /// The reason of the last end, if the container started again.
    last_end: Option<String>,
}

fn read_state(status: &Value, is_init: bool, now: Timestamp) -> ContainerState {
    let time = |value: &Value| {
        value
            .as_str()
            .and_then(|time| time.parse::<Timestamp>().ok())
    };
    let state = &status["state"];
    let ended = |end: &Value| {
        let code = end["exitCode"].as_i64().unwrap_or(0);
        match text(end, "/reason") {
            "" | "Error" | "Completed" => format!("ended with exit code {code}"),
            reason => format!("ended with exit code {code} ({reason})"),
        }
    };
    let (text, health) = if let Some(running) = state.get("running").filter(|it| !it.is_null()) {
        let age = format::age(time(&running["startedAt"]), now);
        if status["ready"] == true || is_init {
            (format!("Runs since {age}"), Health::Good)
        } else {
            (format!("Runs since {age}, not ready"), Health::Pending)
        }
    } else if let Some(end) = state.get("terminated").filter(|it| !it.is_null()) {
        let is_good = end["exitCode"] == 0;
        let words = ended(end);
        let words = format!("E{}", &words[1..]);
        (words, if is_good { Health::Good } else { Health::Bad })
    } else {
        let reason = text(state, "/waiting/reason");
        let is_bad = reason.ends_with("BackOff") || reason.contains("Err");
        let words = match reason {
            "" => "Waits".to_owned(),
            "ContainerCreating" | "PodInitializing" => "Starts".to_owned(),
            reason => format!("Waits: {reason}"),
        };
        (words, if is_bad { Health::Bad } else { Health::Pending })
    };
    let last = &status["lastState"]["terminated"];
    let last_end = (!last.is_null()).then(|| {
        let when = time(&last["finishedAt"]).map(|time| format::ago(time, now));
        match when {
            Some(when) => format!("The last run {} {when}", ended(last)),
            None => format!("The last run {}", ended(last)),
        }
    });
    ContainerState {
        text,
        health,
        last_end,
    }
}

impl DetailsPanel {
    /// Shows a box for each container.
    pub(super) fn render_containers(
        &self,
        object: &Object,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let json = object.json();
        let is_pod = object.kind() == "Pod";
        let spec = if is_pod {
            json.pointer("/spec")
        } else {
            json.pointer("/spec/template/spec")
                .or_else(|| json.pointer("/spec/jobTemplate/spec/template/spec"))
        }?;
        let usage = is_pod.then(|| {
            let model = self.model.read(cx);
            PodUsage::new(object, model.usage().pods.get(object.key()))
        });
        let lists = [
            ("containers", "containerStatuses", ""),
            ("initContainers", "initContainerStatuses", "Starts first"),
            (
                "ephemeralContainers",
                "ephemeralContainerStatuses",
                "Debugging",
            ),
        ];
        let mut boxes = Vec::new();
        for (list, statuses, role) in lists {
            for container in spec[list].as_array().into_iter().flatten() {
                let name = text(container, "/name");
                let status = json["status"][statuses]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|status| status["name"] == name);
                let load = usage
                    .as_ref()
                    .and_then(|usage| usage.containers.iter().find(|usage| usage.name == name));
                boxes.push(self.render_container(boxes.len(), container, status, role, load, cx));
            }
        }
        if boxes.is_empty() {
            return None;
        }
        let title = if boxes.len() == 1 {
            "Container"
        } else {
            "Containers"
        };
        Some(section(title, v_flex().gap_2().children(boxes)).into_any_element())
    }

    fn render_container(
        &self,
        index: usize,
        container: &Value,
        status: Option<&Value>,
        role: &'static str,
        load: Option<&ContainerUsage>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let state = status.map(|status| read_state(status, !role.is_empty(), Timestamp::now()));
        let restarts = status
            .and_then(|status| status["restartCount"].as_u64())
            .unwrap_or(0);
        let theme = cx.theme();
        let (border, radius) = (theme.border, theme.radius);
        let mut known = Vec::new();
        if let Some(state) = &state
            && restarts > 0
        {
            let count = format::count(usize::try_from(restarts).unwrap_or(usize::MAX), "time");
            let text = match &state.last_end {
                Some(end) => format!("{count}. {end}"),
                None => count,
            };
            known.push(fact("Restarted", text!(text)));
        }
        known.extend(render_loads(container, load, cx));
        let sources = self.render_sources(index, container, cx);
        if !sources.is_empty() {
            known.push(fact("Environment", v_flex().children(sources)));
        }
        let mounts = items(container, "/volumeMounts").iter().enumerate();
        let mounts = mounts.map(|(index, mount)| {
            let mode = if mount["readOnly"] == true {
                " (read only)"
            } else {
                ""
            };
            let line = format!("{}{mode}", text(mount, "/mountPath"));
            h_flex()
                .id(("mount", index))
                .items_baseline()
                .gap_1p5()
                .child(code(line, cx).text_size(CAPTION).min_w_0())
                .child(caption(text(mount, "/name").to_owned(), cx))
        });
        // Kubernetes adds this volume to all pods, so it explains nothing.
        let mounts: Vec<Stateful<Div>> = mounts
            .zip(items(container, "/volumeMounts"))
            .filter(|(_, mount)| !text(mount, "/name").starts_with("kube-api-access-"))
            .map(|(line, _)| line)
            .collect();
        if !mounts.is_empty() {
            known.push(fact("Mounts", v_flex().gap_0p5().children(mounts)));
        }
        v_flex()
            .id(("container", index))
            .gap_2()
            .p_3()
            .rounded(radius)
            .border_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .text_size(BODY)
                    .child(
                        div()
                            .font_semibold()
                            .min_w_0()
                            .truncate()
                            .child(text!(text(container, "/name").to_owned())),
                    )
                    .when(!role.is_empty(), |this| this.child(caption(role, cx)))
                    .child(div().flex_1())
                    .children(state.map(|state| {
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .text_color(health_color(state.health, cx))
                            .child(state_shape(state.health, cx))
                            .child(text!(state.text))
                    })),
            )
            .child(
                code(text(container, "/image").to_owned(), cx)
                    .text_size(CAPTION)
                    .line_height(relative(1.45))
                    .text_color(cx.theme().muted_foreground),
            )
            .children((!known.is_empty()).then(|| facts(known)))
    }

    /// Shows the objects and the values that become variables of the environment.
    fn render_sources(
        &self,
        index: usize,
        container: &Value,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let namespace = self.object.namespace();
        let mut lines = Vec::new();
        let mut from = |label: String, kind: &'static str, name: &str| {
            let id = SharedString::from(format!("source-{index}-{}", lines.len()));
            let link = self.reference("", kind, namespace, name, cx);
            lines.push(
                h_flex()
                    .id(("source", lines.len()))
                    .gap_1p5()
                    .child(code(label, cx).text_size(CAPTION))
                    .child(caption("from", cx))
                    .child(object_link(
                        id,
                        link,
                        format!("{kind} {name}"),
                        &self.model,
                        cx,
                    ))
                    .into_any_element(),
            );
        };
        for source in items(container, "/envFrom") {
            for (field, kind) in [("configMapRef", "ConfigMap"), ("secretRef", "Secret")] {
                if let Some(name) = source[field]["name"].as_str() {
                    from("All keys".to_owned(), kind, name);
                }
            }
        }
        let mut plain_values = Vec::new();
        for variable in items(container, "/env") {
            let name = text(variable, "/name").to_owned();
            let source = &variable["valueFrom"];
            let (config, secret) = (&source["configMapKeyRef"], &source["secretKeyRef"]);
            if let Some(object) = config["name"].as_str() {
                from(name, "ConfigMap", object);
            } else if let Some(object) = secret["name"].as_str() {
                from(name, "Secret", object);
            } else if let Some(path) = source["fieldRef"]["fieldPath"].as_str() {
                plain_values.push(format!("{name}={path}"));
            } else {
                plain_values.push(format!("{name}={}", text(variable, "/value")));
            }
        }
        lines.extend(plain_values.into_iter().enumerate().map(|(index, line)| {
            code(line, cx)
                .id(("variable", index))
                .py_0p5()
                .text_size(CAPTION)
                .line_clamp(3)
                .into_any_element()
        }));
        lines
    }
}

/// Returns the use of the processors and of the memory with their limits.
fn render_loads(container: &Value, load: Option<&ContainerUsage>, cx: &App) -> Vec<Fact> {
    let resources = &container["resources"];
    let described = |amount: &str| {
        let request = text(resources, &format!("/requests/{amount}"));
        let limit = text(resources, &format!("/limits/{amount}"));
        match (request, limit) {
            ("", "") => "No request and no limit".to_owned(),
            ("", limit) => format!("limit {limit}"),
            (request, "") => format!("request {request}, no limit"),
            (request, limit) => format!("request {request}, limit {limit}"),
        }
    };
    let row = |name: &'static str,
               amount: &str,
               used: Option<u64>,
               limits: (Option<u64>, Option<u64>),
               print: fn(u64) -> String| {
        let content = match used {
            Some(used) => v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(used_amount(print(used), used, limits.1))
                        .child(caption(described(amount), cx)),
                )
                .child(load_bar(used, limits.0, limits.1, cx).w_full()),
            None => v_flex().child(caption(described(amount), cx)),
        };
        fact(name, content)
    };
    let used = load.and_then(|load| load.used).unwrap_or_default();
    let limits = |read: fn(&wheelhouse_core::Amounts) -> Option<u64>| match load {
        Some(load) => (read(&load.requests), read(&load.limits)),
        None => (None, None),
    };
    vec![
        row(
            "CPU",
            "cpu",
            used.cpu_millis,
            limits(|amounts| amounts.cpu_millis),
            format::cpu,
        ),
        row(
            "Memory",
            "memory",
            used.memory_bytes,
            limits(|amounts| amounts.memory_bytes),
            format::bytes,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_container_has_a_state_in_words() {
        let now: Timestamp = "2026-03-12T10:00:00Z".parse().unwrap();
        let read = |status: Value| {
            let state = read_state(&status, false, now);
            (state.text, state.health, state.last_end)
        };
        let running =
            json!({"ready": true, "state": {"running": {"startedAt": "2026-03-12T09:58:00Z"}}});
        assert_eq!(
            read(running),
            ("Runs since 2m".to_owned(), Health::Good, None)
        );
        let ended = json!({"state": {"terminated": {"exitCode": 137, "reason": "OOMKilled"}}});
        assert_eq!(
            read(ended),
            (
                "Ended with exit code 137 (OOMKilled)".to_owned(),
                Health::Bad,
                None
            )
        );
        let waiting = json!({
            "state": {"waiting": {"reason": "CrashLoopBackOff"}},
            "lastState": {"terminated": {"exitCode": 1, "reason": "Error"}},
        });
        assert_eq!(
            read(waiting),
            (
                "Waits: CrashLoopBackOff".to_owned(),
                Health::Bad,
                Some("The last run ended with exit code 1".to_owned())
            )
        );
        let starting = json!({"state": {"waiting": {"reason": "ContainerCreating"}}});
        assert_eq!(read(starting), ("Starts".to_owned(), Health::Pending, None));
    }
}
