//! A shell in a container.

use futures_util::StreamExt as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Task, TestSupportExt as _,
    Window,
    component::{ActiveTheme as _, Sizable as _, Theme, button::Button, v_flex},
    div,
};
use wheelhouse_core::{
    Control, DebugOptions, Error, ObjectRef, ShellEvent, ShellOptions, WindowSize,
};
use wheelhouse_terminal::{OptionKey, Style, Terminal, TerminalEvent};

use super::elements::{Placeholder, plain, reading};
use crate::{
    assets::IconName,
    engine::Keyboard,
    model::ClusterModel,
    settings::Settings,
    theme::{BODY, ansi},
};

/// A small image with a shell and tools for the network and the files.
pub const DEBUG_IMAGE: &str = "busybox:1.37";
/// The exit codes of a program that does not exist or cannot start.
const NO_PROGRAM: [i32; 2] = [126, 127];

/// The program of a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// A program of the container. An empty command selects the best shell.
    Shell {
        container: Option<String>,
        command: Vec<String>,
    },
    /// A temporary container with its own image.
    Debug {
        image: String,
        target: Option<String>,
    },
}

/// Asks for a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellRequest {
    pub pod: ObjectRef,
    pub program: Program,
}

enum State {
    Starting,
    Running,
    Ended,
    Failed(Error),
}

pub struct ShellView {
    model: Entity<ClusterModel>,
    request: ShellRequest,
    state: State,
    /// Whether the container probably has no shell.
    has_no_shell: bool,
    terminal: Entity<Terminal>,
    keyboard: Option<Box<dyn Keyboard>>,
    size: WindowSize,
    _work: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ShellView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.terminal.focus_handle(cx)
    }
}

/// Returns the appearance of a terminal in the present theme.
fn style(window: &Window, cx: &App) -> Style {
    let theme = cx.theme();
    Style {
        foreground: theme.foreground,
        background: theme.background,
        cursor: theme.primary,
        selection: theme.primary.opacity(0.25),
        ansi: ansi(cx),
        font_family: theme.mono_font_family.clone(),
        font_size: BODY.to_pixels(window.rem_size()),
    }
}

/// Returns the effect of ⌥ that the user selected.
fn option_key(cx: &App) -> OptionKey {
    if Settings::get(cx).option_types_symbols {
        OptionKey::Symbols
    } else {
        OptionKey::Meta
    }
}

/// Returns whether an error means that the image has no shell.
fn has_no_shell(error: &Error) -> bool {
    let message = error.to_string();
    ["executable file not found", "no such file or directory"]
        .iter()
        .any(|reason| message.contains(reason))
}

impl ShellView {
    pub fn new(
        model: Entity<ClusterModel>,
        request: ShellRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let style = style(window, cx);
        let terminal = cx.new(|cx| {
            let mut terminal = Terminal::new(style, window, cx);
            terminal.set_option_key(option_key(cx));
            terminal
        });
        let subscriptions = vec![
            cx.subscribe(&terminal, Self::handle),
            cx.observe_global_in::<Theme>(window, Self::restyle),
            cx.observe_global_in::<Settings>(window, |this, window, cx| {
                let option_key = option_key(cx);
                this.terminal
                    .update(cx, |terminal, _| terminal.set_option_key(option_key));
                // The size of the text changes after the settings.
                cx.defer_in(window, Self::restyle);
            }),
        ];
        let mut this = Self {
            model,
            request,
            state: State::Starting,
            has_no_shell: false,
            terminal,
            keyboard: None,
            size: WindowSize::default(),
            _work: None,
            _subscriptions: subscriptions,
        };
        this.start(window, cx);
        this
    }

    pub fn request(&self) -> &ShellRequest {
        &self.request
    }

    /// Returns whether the program did not end yet.
    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Starting | State::Running)
    }

    #[cfg(test)]
    pub fn text(&self, cx: &App) -> String {
        self.terminal.read(cx).text()
    }

    fn restyle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = style(window, cx);
        self.terminal
            .update(cx, |terminal, cx| terminal.set_style(style, cx));
    }

    fn handle(&mut self, _: Entity<Terminal>, event: &TerminalEvent, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Input(bytes) => {
                if let Some(keyboard) = &self.keyboard {
                    keyboard.write(bytes.clone());
                }
            }
            TerminalEvent::Resized { columns, rows } => {
                self.size = WindowSize {
                    columns: *columns,
                    rows: *rows,
                };
                if let Some(keyboard) = &self.keyboard {
                    keyboard.resize(self.size);
                }
            }
            TerminalEvent::OpenLink(address) => cx.open_url(address),
            TerminalEvent::Title(_) | TerminalEvent::Bell => {}
        }
    }

    /// Starts the program. The previous one ends.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard = None;
        self.has_no_shell = false;
        self.state = State::Starting;
        cx.notify();
        let Some(api) = self.model.update(cx, ClusterModel::api_for_change) else {
            self.state = State::Failed(self.model.read(cx).no_connection());
            return;
        };
        let (request, size) = (self.request.clone(), self.size);
        let opening = cx.background_spawn(async move {
            let control = Control::default();
            match request.program {
                Program::Shell { container, command } => {
                    let mut options = ShellOptions {
                        container,
                        size,
                        ..ShellOptions::default()
                    };
                    if !command.is_empty() {
                        options.command = command;
                    }
                    api.shell(&request.pod, &options, &control)
                }
                Program::Debug { image, target } => {
                    let options = DebugOptions {
                        image,
                        target,
                        command: Vec::new(),
                        size,
                    };
                    api.debug_shell(&request.pod, &options, &control)
                }
            }
        });
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            let opened = opening.await;
            let events = this.update_in(cx, |this, window, cx| {
                cx.notify();
                match opened {
                    Ok((keyboard, events)) => {
                        // The size can change while the program starts.
                        keyboard.resize(this.size);
                        this.keyboard = Some(keyboard);
                        this.state = State::Running;
                        this.terminal.focus_handle(cx).focus(window, cx);
                        Some(events)
                    }
                    Err(error) => {
                        this.has_no_shell = has_no_shell(&error);
                        this.state = State::Failed(error);
                        None
                    }
                }
            });
            let Ok(Some(mut events)) = events else {
                return;
            };
            while let Some(event) = events.next().await {
                // The tab can be closed.
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn receive(&mut self, event: ShellEvent, cx: &mut Context<Self>) {
        let result = match event {
            ShellEvent::Output(bytes) => {
                self.terminal
                    .update(cx, |terminal, cx| terminal.write(&bytes, cx));
                return;
            }
            ShellEvent::Ended(result) => result,
        };
        let message = match &result {
            Ok(0) => "The shell ended.".to_owned(),
            Ok(code) => format!("The shell ended with exit code {code}."),
            Err(error) => plain(error),
        };
        self.has_no_shell = match &result {
            Ok(code) => NO_PROGRAM.contains(code),
            Err(error) => has_no_shell(error),
        };
        self.keyboard = None;
        self.state = State::Ended;
        self.terminal
            .update(cx, |terminal, cx| terminal.end(message.into(), cx));
        cx.notify();
    }

    /// Replaces the shell with a temporary container.
    fn debug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match &self.request.program {
            Program::Shell { container, .. } => container.clone(),
            Program::Debug { target, .. } => target.clone(),
        };
        self.request.program = Program::Debug {
            image: DEBUG_IMAGE.to_owned(),
            target,
        };
        self.start(window, cx);
    }

    fn render_again(&self, cx: &mut Context<Self>) -> Button {
        Button::new("start-shell-again")
            .outline()
            .small()
            .label("Start again")
            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
    }

    fn render_debug(&self, cx: &mut Context<Self>) -> Button {
        Button::new("start-debug-container")
            .outline()
            .small()
            .label("Start a debug container")
            .on_click(cx.listener(|this, _, window, cx| this.debug(window, cx)))
    }
}

/// Explains the effect of a temporary container.
pub const DEBUG_EXPLANATION: &str = "Kubernetes adds a temporary container with its own tools to \
    the pod. The container stays in the description of the pod until the pod is deleted.";

impl Render for ShellView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.state {
            State::Starting => reading(
                match self.request.program {
                    Program::Shell { .. } => "Starting the shell…",
                    Program::Debug { .. } => "Starting the debug container…",
                },
                cx,
            )
            .into_any_element(),
            State::Failed(_) if self.has_no_shell => {
                Placeholder::new(IconName::SquareTerminal, "The image has no shell")
                    .explanation(DEBUG_EXPLANATION)
                    .action(self.render_debug(cx))
                    .render(cx)
                    .into_any_element()
            }
            State::Failed(error) => {
                Placeholder::new(IconName::SquareTerminal, "The shell did not start")
                    .explanation(plain(error))
                    .action(self.render_again(cx))
                    .render(cx)
                    .into_any_element()
            }
            State::Running => self.terminal.clone().into_any_element(),
            State::Ended => {
                let button = if self.has_no_shell {
                    self.render_debug(cx)
                } else {
                    self.render_again(cx)
                };
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(self.terminal.clone()))
                    .child(div().px_3().pb_3().child(button))
                    .into_any_element()
            }
        };
        div().id("shell").test_support().size_full().child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_shell_is_known() {
        let missing = "exec failed: exec: \"/bin/sh\": stat /bin/sh: no such file or directory";
        assert!(has_no_shell(&Error::NotPossible(missing.to_owned())));
        assert!(!has_no_shell(&Error::Forbidden("pods/exec".to_owned())));
    }
}
