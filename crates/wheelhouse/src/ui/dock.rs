//! The area at the bottom of the window that keeps logs, shells, and ports.

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex},
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::{
    elements::icon_button,
    log_view::LogView,
    ports::PortsView,
    shell_view::{Program, ShellRequest, ShellView},
};
use crate::{
    assets::IconName,
    model::{ClusterModel, forwards::Forwards},
    theme::BODY,
};

const TAB_HEIGHT: f32 = 28.;
const WIDEST_TAB: f32 = 260.;

/// Something that stays in the area while the user looks at other objects.
#[derive(Clone)]
enum Item {
    Log(Entity<LogView>),
    Shell(Entity<ShellView>),
    Ports(Entity<PortsView>),
}

impl Item {
    fn icon(&self) -> IconName {
        match self {
            Self::Log(_) => IconName::ScrollText,
            Self::Shell(_) => IconName::SquareTerminal,
            Self::Ports(_) => IconName::Plug,
        }
    }

    fn title(&self, cx: &App) -> SharedString {
        match self {
            Self::Log(log) => format!("Log of {}", log.read(cx).object().name()),
            Self::Shell(shell) => {
                let request = shell.read(cx).request();
                let name = match request.program {
                    Program::Shell { .. } => "Shell",
                    Program::Debug { .. } => "Debug shell",
                };
                format!("{name} in {}", request.pod.name())
            }
            Self::Ports(_) => "Ports".to_owned(),
        }
        .into()
    }
}

/// The last tab is closed, or the user hid the area.
pub struct Hidden;

pub struct Dock {
    model: Entity<ClusterModel>,
    forwards: Entity<Forwards>,
    items: Vec<Item>,
    active: usize,
}

impl EventEmitter<Hidden> for Dock {}

impl Dock {
    pub fn new(model: Entity<ClusterModel>, cx: &mut Context<Self>) -> Self {
        let forwards = cx.new(|cx| Forwards::new(model.clone(), cx));
        Self {
            model,
            forwards,
            items: Vec::new(),
            active: 0,
        }
    }

    pub fn forwards(&self) -> &Entity<Forwards> {
        &self.forwards
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn add(&mut self, item: Item, cx: &mut Context<Self>) {
        self.items.push(item);
        self.active = self.items.len() - 1;
        cx.notify();
    }

    /// Keeps a log.
    pub fn keep_log(&mut self, log: Entity<LogView>, cx: &mut Context<Self>) {
        log.update(cx, |log, _| log.set_kept());
        self.add(Item::Log(log), cx);
    }

    pub fn open_shell(
        &mut self,
        request: ShellRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.model.clone();
        let shell = cx.new(|cx| ShellView::new(model, request, window, cx));
        self.add(Item::Shell(shell), cx);
    }

    /// Shows the list of the forwarded ports.
    pub fn show_ports(&mut self, cx: &mut Context<Self>) {
        let known = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Ports(_)));
        match known {
            Some(position) => self.active = position,
            None => {
                let forwards = self.forwards.clone();
                let ports = cx.new(|cx| PortsView::new(forwards, cx));
                self.add(Item::Ports(ports), cx);
            }
        }
        cx.notify();
    }

    /// Returns the number of the shells whose program did not end yet.
    pub fn open_shells(&self, cx: &App) -> usize {
        let is_open = |item: &&Item| match item {
            Item::Shell(shell) => shell.read(cx).is_open(),
            Item::Log(_) | Item::Ports(_) => false,
        };
        self.items.iter().filter(is_open).count()
    }

    /// Returns the visible log.
    pub fn log(&self) -> Option<&Entity<LogView>> {
        match self.items.get(self.active)? {
            Item::Log(log) => Some(log),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn shell_text(&self, cx: &App) -> Option<String> {
        match self.items.get(self.active)? {
            Item::Shell(shell) => Some(shell.read(cx).text(cx)),
            _ => None,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.items.get(self.active) {
            Some(Item::Log(log)) => log.focus_handle(cx).focus(window, cx),
            Some(Item::Shell(shell)) => shell.focus_handle(cx).focus(window, cx),
            Some(Item::Ports(_)) | None => {}
        }
    }

    fn close(&mut self, position: usize, cx: &mut Context<Self>) {
        self.items.remove(position);
        if self.active > position || self.active == self.items.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.items.is_empty() {
            cx.emit(Hidden);
        }
        cx.notify();
    }

    fn render_tab(&self, position: usize, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_active = position == self.active;
        let title = item.title(cx);
        let (hover, muted) = (theme.list_hover, theme.muted);
        h_flex()
            .id(("dock-tab", position))
            .test_support()
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(is_active)
            .focusable()
            .tab_stop(true)
            .flex_none()
            .h(px(TAB_HEIGHT))
            .max_w(px(WIDEST_TAB))
            .gap_2()
            .pl_2()
            .pr_1()
            .rounded(theme.radius)
            .text_size(BODY)
            .when(is_active, |this| this.bg(muted))
            .when(!is_active, |this| {
                this.text_color(theme.muted_foreground)
                    .hover(|this| this.bg(hover))
            })
            .focus_visible(|this| this.bg(hover))
            .child(Icon::new(item.icon()).small())
            .child(div().min_w_0().truncate().child(title.clone()))
            .child(
                icon_button(
                    ("close-dock-tab", position),
                    IconName::X,
                    format!("Close {title}"),
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close(position, cx);
                })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.active = position;
                this.focus(window, cx);
                cx.notify();
            }))
            .into_any_element()
    }
}

impl Render for Dock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.items.clone();
        let tabs: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(position, item)| self.render_tab(position, item, cx))
            .collect();
        let content = match self.items.get(self.active) {
            Some(Item::Log(log)) => log.clone().into_any_element(),
            Some(Item::Shell(shell)) => shell.clone().into_any_element(),
            Some(Item::Ports(ports)) => ports.clone().into_any_element(),
            None => div().into_any_element(),
        };
        v_flex()
            .id("dock")
            .test_support()
            .size_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .id("dock-tabs")
                            .role(Role::TabList)
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .overflow_x_scroll()
                            .children(tabs),
                    )
                    .child(
                        icon_button("hide-dock", IconName::ChevronDown, "Hide the area")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Hidden))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
