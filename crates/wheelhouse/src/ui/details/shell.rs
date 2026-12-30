//! The choices before the app opens a shell.

use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    Styled as _, Window,
    component::{
        Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
};
use wheelhouse_core::{Action, ObjectRef, ResourceType};
use wheelhouse_insight::Operation;

use crate::{
    model::{ClusterModel, kinds::to_insight},
    ui::{
        elements::{caption, commands, heading, paragraph},
        shell_view::{DEBUG_EXPLANATION, DEBUG_IMAGE, Program, ShellRequest},
    },
};

pub struct ShellForm {
    model: Entity<ClusterModel>,
    pod: ObjectRef,
    containers: Vec<String>,
    container: Option<String>,
    command: Entity<InputState>,
    image: Entity<InputState>,
}

impl EventEmitter<ShellRequest> for ShellForm {}

impl ShellForm {
    pub fn new(
        model: Entity<ClusterModel>,
        pod: ObjectRef,
        containers: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let command = cx.new(|cx| {
            InputState::new(window, cx).placeholder("bash, or sh in an image without bash")
        });
        let image = cx.new(|cx| InputState::new(window, cx).default_value(DEBUG_IMAGE));
        for input in [&command, &image] {
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            pod,
            container: containers.first().cloned(),
            containers,
            command,
            image,
        }
    }

    fn open_shell(&self, cx: &mut Context<Self>) {
        let command = self.command.read(cx).value();
        cx.emit(ShellRequest {
            pod: self.pod.clone(),
            program: Program::Shell {
                container: self.container.clone(),
                command: command.split_whitespace().map(str::to_owned).collect(),
            },
        });
    }

    fn open_debug(&self, cx: &mut Context<Self>) {
        cx.emit(ShellRequest {
            pod: self.pod.clone(),
            program: Program::Debug {
                image: self.image.read(cx).value().trim().to_owned(),
                target: self.container.clone(),
            },
        });
    }

    fn render_container(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, containers) = (cx.entity(), self.containers.clone());
        let selected = self.container.clone();
        Button::new("shell-container")
            .outline()
            .label(selected.clone().unwrap_or_default())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                containers.iter().fold(menu, |menu, container| {
                    let (view, container) = (view.clone(), container.clone());
                    let is_selected = selected.as_ref() == Some(&container);
                    let item = PopupMenuItem::new(container.clone()).checked(is_selected);
                    menu.item(item.on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| {
                            view.container = Some(container.clone());
                            cx.notify();
                        });
                    }))
                })
            })
    }
}

impl Render for ShellForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let namespace = self.pod.namespace();
        let obstacle = |verb: &str, part: &str| {
            let action = Action::new(verb, ResourceType::pods()).on(part);
            model.obstacle(&action, namespace, cx)
        };
        let (no_shell, no_debug) = (
            obstacle("create", "exec"),
            obstacle("patch", "ephemeralcontainers"),
        );
        let command = self.command.read(cx).value();
        let program: Vec<String> = if command.trim().is_empty() {
            vec!["sh".to_owned()]
        } else {
            command.split_whitespace().map(str::to_owned).collect()
        };
        let image = self.image.read(cx).value().trim().to_owned();
        let container = self.container.clone().unwrap_or_default();
        let context = model.context().name.clone();
        let line = |operation: Operation| [operation.command(Some(&context)).to_string()];
        let exec = line(Operation::Exec {
            pod: to_insight(&self.pod),
            container: container.clone(),
            program,
        });
        let debug = line(Operation::Debug {
            pod: to_insight(&self.pod),
            image: image.clone(),
            target: container,
        });
        v_flex()
            .gap_6()
            .p_4()
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_1p5()
                            .items_start()
                            .child(caption("Container", cx))
                            .child(self.render_container(cx)),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(caption("Program", cx))
                            .child(Input::new(&self.command).aria_label("Program")),
                    )
                    .child(commands("copy-exec", &exec, cx))
                    .child(
                        h_flex().child(
                            Button::new("open-shell")
                                .primary()
                                .label("Open the shell")
                                .disabled(no_shell.is_some())
                                .on_click(cx.listener(|this, _, _, cx| this.open_shell(cx))),
                        ),
                    )
                    .children(no_shell.map(|reason| caption(reason, cx))),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(heading("If the image has no shell"))
                    .child(paragraph(DEBUG_EXPLANATION))
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(caption("Image with the tools", cx))
                            .child(Input::new(&self.image).aria_label("Image with the tools")),
                    )
                    .child(commands("copy-debug", &debug, cx))
                    .child(
                        h_flex().child(
                            Button::new("open-debug-shell")
                                .outline()
                                .small()
                                .label("Start a debug container")
                                .disabled(no_debug.is_some() || image.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.open_debug(cx))),
                        ),
                    )
                    .children(no_debug.map(|reason| caption(reason, cx))),
            )
    }
}
