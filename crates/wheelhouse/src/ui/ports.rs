//! The list of the forwarded ports.

use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollHandle, Styled as _, Subscription, Window,
    component::{ActiveTheme as _, Sizable as _, button::Button, h_flex, v_flex},
    div, text,
};
use wheelhouse_insight::Health;

use super::elements::{caption, code, explained, icon_button, plain, scroll_area, state_shape};
use crate::{
    assets::IconName,
    format,
    model::forwards::{Forward, ForwardState, Forwards},
    theme::{BODY, health_color},
};

pub struct PortsView {
    forwards: Entity<Forwards>,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl PortsView {
    pub fn new(forwards: Entity<Forwards>, cx: &mut Context<Self>) -> Self {
        Self {
            _subscription: cx.observe(&forwards, |_, _, cx| cx.notify()),
            forwards,
            scroll: ScrollHandle::new(),
        }
    }
}

/// Returns the state of a port in words.
fn describe(forward: &Forward) -> (Health, String) {
    match &forward.state {
        ForwardState::Off => (Health::Off, "Closed".to_owned()),
        ForwardState::Starting => (Health::Pending, "Opening…".to_owned()),
        ForwardState::Failed(error) => (Health::Bad, plain(error)),
        ForwardState::On(_, None) => (Health::Good, "Open".to_owned()),
        ForwardState::On(_, Some(status)) => {
            if let Some(problem) = &status.problem {
                return (Health::Bad, plain(problem));
            }
            match &status.pod {
                None => (Health::Pending, "Waits for a ready pod".to_owned()),
                Some(pod) => (
                    Health::Good,
                    format!(
                        "Open to {pod}. {}, {} received, {} sent",
                        format::count(status.connections, "connection"),
                        format::bytes(status.received),
                        format::bytes(status.sent)
                    ),
                ),
            }
        }
    }
}

fn render_forward(
    forward: &Forward,
    forwards: &Entity<Forwards>,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = forward.id();
    let (health, state) = describe(forward);
    let local = forward.local_port.map_or_else(
        || "a free port".to_owned(),
        |port| format!("localhost:{port}"),
    );
    let object = &forward.object;
    let button = |name: &'static str, label: &'static str| {
        Button::new((name, id)).outline().small().label(label)
    };
    let change = |change: fn(&mut Forwards, usize, &mut Context<Forwards>)| {
        let forwards = forwards.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            forwards.update(cx, |forwards, cx| change(forwards, id, cx));
        }
    };
    let address = match &forward.state {
        ForwardState::On(address, _) => Some(address.port()),
        _ => None,
    };
    h_flex()
        .id(("port", id))
        .w_full()
        .gap_4()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_size(BODY)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(code(local, cx))
                        .child(caption("leads to", cx))
                        .child(div().min_w_0().truncate().child(text!(format!(
                            "{} {}, port {}",
                            object.resource.kind,
                            object.name(),
                            forward.port
                        )))),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_color(health_color(health, cx))
                        .child(state_shape(health, cx))
                        .child(caption(state, cx).min_w_0().truncate()),
                ),
        )
        .children(address.map(|port| {
            button("open-port", "Open in the browser")
                .on_click(move |_, _, cx| cx.open_url(&format!("http://localhost:{port}")))
        }))
        .child(if forward.is_on() {
            button("stop-port", "Stop").on_click(change(Forwards::stop))
        } else {
            button("start-port", "Start again").on_click(change(Forwards::start))
        })
        .child(
            icon_button(
                ("remove-port", id),
                IconName::X,
                "Remove the port from the list",
            )
            .on_click(change(Forwards::remove)),
        )
}

impl Render for PortsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.forwards.read(cx).items();
        if items.is_empty() {
            return explained(
                IconName::Plug,
                "No forwarded ports",
                "Use “Forward a port…” in the details of a pod, a service, or a workload.",
            )
            .into_any_element();
        }
        let rows: Vec<_> = items
            .iter()
            .map(|forward| render_forward(forward, &self.forwards, cx))
            .collect();
        scroll_area("ports", &self.scroll, |area| area.children(rows)).into_any_element()
    }
}
