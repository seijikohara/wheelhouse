//! Asks for the port of an object, and for the port of the Mac.

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
        h_flex,
        input::{Input, InputState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::ObjectRef;
use wheelhouse_insight::Operation;

use crate::{
    model::{forwards::Forwards, kinds::to_insight},
    ui::{
        elements::{caption, commands, paragraph},
        held_keys,
    },
};

const WIDTH: f32 = 460.;

struct ForwardDialog {
    forwards: Entity<Forwards>,
    object: ObjectRef,
    /// The ports in the description of the object with their names.
    ports: Vec<(u16, String)>,
    port: Entity<InputState>,
    local_port: Entity<InputState>,
    _events: [Subscription; 2],
}

/// Asks for the ports, and opens the port of the Mac.
pub fn open(
    forwards: &Entity<Forwards>,
    object: ObjectRef,
    ports: Vec<(u16, String)>,
    window: &mut Window,
    cx: &mut App,
) {
    let first = ports.first().map(|(port, _)| port.to_string());
    let port = cx.new(|cx| InputState::new(window, cx).default_value(first.unwrap_or_default()));
    let local_port =
        cx.new(|cx| InputState::new(window, cx).placeholder("The system selects a free port"));
    let title = SharedString::from(format!("Forward a port of {}", object.name()));
    let view = cx.new(|cx| ForwardDialog {
        _events: [
            cx.observe(&port, |_, _, cx| cx.notify()),
            cx.observe(&local_port, |_, _, cx| cx.notify()),
        ],
        forwards: forwards.clone(),
        object,
        ports,
        port: port.clone(),
        local_port,
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        let (on_key, on_click) = (view.clone(), view.clone());
        let is_valid = view.read(cx).answer(cx).is_some();
        dialog
            .title(title.clone())
            .w(px(WIDTH))
            .child(held_keys::ignore_in_dialog(div()).child(view.clone()))
            .on_ok(move |_, _, cx| on_key.update(cx, |view, cx| view.confirm(cx)))
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-forward")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("confirm-forward")
                            .primary()
                            .label("Forward the port")
                            .disabled(!is_valid)
                            .on_click(move |_, window, cx| {
                                if on_click.update(cx, |view, cx| view.confirm(cx)) {
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        port.update(cx, |port, cx| port.focus(window, cx));
    });
}

/// Returns a port number. Zero is not a port.
fn number(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|port| *port > 0)
}

impl ForwardDialog {
    /// Returns the ports, if both texts are valid.
    fn answer(&self, cx: &App) -> Option<(u16, Option<u16>)> {
        let port = number(&self.port.read(cx).value())?;
        let local = self.local_port.read(cx).value();
        if local.trim().is_empty() {
            return Some((port, None));
        }
        Some((port, Some(number(&local)?)))
    }

    fn confirm(&self, cx: &mut Context<Self>) -> bool {
        let Some((port, local_port)) = self.answer(cx) else {
            return false;
        };
        let object = self.object.clone();
        self.forwards.update(cx, |forwards, cx| {
            forwards.add(object, port, local_port, cx)
        });
        true
    }
}

impl Render for ForwardDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = |name: &'static str, input: Input, cx: &App| {
            v_flex()
                .id(name)
                .gap_1p5()
                .child(caption(name, cx))
                .child(input.aria_label(name))
        };
        let choices = self.ports.iter().map(|(port, name)| {
            let (input, port) = (self.port.clone(), *port);
            let label = if name.is_empty() {
                port.to_string()
            } else {
                format!("{port} {name}")
            };
            Button::new(("choose-port", usize::from(port)))
                .outline()
                .small()
                .label(label)
                .on_click(move |_, window, cx| {
                    input.update(cx, |input, cx| {
                        input.set_value(port.to_string(), window, cx);
                    });
                })
        });
        let command = self.answer(cx).map(|(port, local)| {
            let operation = Operation::PortForward {
                object: to_insight(&self.object),
                local: local.unwrap_or(port),
                remote: port,
            };
            let context = self.forwards.read(cx).context_name(cx);
            commands(
                "copy-forward",
                &[operation.command(Some(&context)).to_string()],
                cx,
            )
        });
        v_flex()
            .gap_4()
            .child(paragraph(
                "Programs on this Mac can then reach the port at localhost. The port closes \
                 when you quit Wheelhouse.",
            ))
            .child(
                v_flex()
                    .gap_2()
                    .child(field("Port of the object", Input::new(&self.port), cx))
                    .child(h_flex().flex_wrap().gap_2().children(choices)),
            )
            .child(field("Port of this Mac", Input::new(&self.local_port), cx))
            .children(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_port_number_is_valid() {
        assert_eq!(number(" 8080 "), Some(8_080));
        assert_eq!(number("0"), None);
        assert_eq!(number("65536"), None);
        assert_eq!(number("http"), None);
    }
}
