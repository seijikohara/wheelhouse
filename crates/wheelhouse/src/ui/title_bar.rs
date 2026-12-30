//! The title bar with the open clusters, the namespaces, and the protection.

use gpui_kit::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _, TitleBar,
        button::{Button, ButtonVariants as _},
        h_flex,
        popover::Popover,
        spinner::Spinner,
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Timestamp;

use super::{
    Shell,
    elements::{NO_VERIFICATION, icon_button, no_verification_mark},
    namespaces::NamespacePicker,
    sidebar,
};
use crate::{
    actions::{
        SelectNamespaces, ShowCommands, ShowContexts, ToggleProtection, WINDOW_CONTEXT, dispatch,
    },
    assets::IconName,
    format,
    model::{ClusterModel, Connection},
    settings::Settings,
    theme::{BODY, CAPTION, TITLE_BAR_HEIGHT, lamp, mark},
};

const TAB_HEIGHT: f32 = 30.;
const WIDEST_TAB: f32 = 220.;

impl Shell {
    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs: Vec<AnyElement> = (0..self.tabs.len())
            .map(|position| self.render_tab(position, cx).into_any_element())
            .collect();
        let model = self.model(cx);
        let is_on = model
            .as_ref()
            .is_some_and(|model| model.read(cx).api().is_some());
        let protection = model
            .as_ref()
            .and_then(|model| render_protection(model.read(cx), cx));
        let namespaces = is_on.then(|| self.render_namespaces(cx));
        let theme = cx.theme();
        let content = h_flex()
            .size_full()
            .min_w_0()
            .gap_2()
            .pl_2()
            .pr_3()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .id("clusters")
                    .role(Role::TabList)
                    .aria_label("Open clusters")
                    .min_w_0()
                    .gap_1()
                    .overflow_hidden()
                    .children(tabs),
            )
            .child(
                icon_button("add-cluster", IconName::Plus, "Open a context")
                    .tooltip_with_action("Open a context", &ShowContexts, Some(WINDOW_CONTEXT))
                    .on_click(dispatch(ShowContexts)),
            )
            .child(div().flex_1())
            .children(protection)
            .children(namespaces)
            .child(
                Button::new("commands")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Search))
                    .label("Search")
                    .tooltip_with_action(
                        "Search resources and commands",
                        &ShowCommands,
                        Some(WINDOW_CONTEXT),
                    )
                    .on_click(dispatch(ShowCommands)),
            );
        let has_sidebar = is_on;
        TitleBar::new()
            .h(TITLE_BAR_HEIGHT)
            .pl(px(0.))
            .border_b_0()
            .bg(theme.background)
            .child(
                h_flex()
                    .size_full()
                    .child(
                        div()
                            .flex_none()
                            .w(if has_sidebar { sidebar::WIDTH } else { px(84.) })
                            .h_full()
                            .when(has_sidebar, |this| {
                                this.bg(theme.sidebar)
                                    .border_r_1()
                                    .border_color(theme.sidebar_border)
                            })
                            .when(!has_sidebar, |this| {
                                this.border_b_1().border_color(theme.border)
                            }),
                    )
                    .child(content),
            )
    }

    fn render_tab(&self, position: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.tabs[position].read(cx).model().read(cx);
        let is_active = self.active == Some(position);
        let name: SharedString = model.context().name.clone().into();
        let problems = model.insight().findings().count();
        let color = mark(usize::from(Settings::get(cx).color(model.id())), cx);
        let is_interrupted = model.interruption().is_some();
        let state = if is_interrupted {
            "not live"
        } else {
            connection_label(model.connection())
        };
        let skips_verification = model.context().skips_verification;
        let mut description = format!("{name}, {state}");
        if skips_verification {
            description = format!("{description}, {NO_VERIFICATION}");
        }
        if problems > 0 {
            description = format!("{description}, {}", format::count(problems, "problem"));
        }
        let theme = cx.theme();
        let (hover, muted) = (theme.list_hover, theme.muted);
        let lamp = lamp(cx);
        h_flex()
            .id(("cluster", position))
            .test_support()
            .group("cluster")
            .role(Role::Tab)
            .aria_label(description.clone())
            .aria_selected(is_active)
            .focusable()
            .tab_stop(true)
            .flex_none()
            .h(px(TAB_HEIGHT))
            .max_w(px(WIDEST_TAB))
            .gap_2()
            .pl_2p5()
            .pr_1()
            .rounded(theme.radius)
            .text_size(BODY)
            .when(is_active, |this| this.bg(muted).font_medium())
            .when(!is_active, |this| {
                this.text_color(theme.muted_foreground)
                    .hover(|this| this.bg(hover))
            })
            .focus_visible(|this| this.bg(hover))
            .child(connection_mark(
                model.connection(),
                is_interrupted,
                color,
                cx,
            ))
            .child(div().min_w_0().truncate().child(name.clone()))
            .when(skips_verification, |this| {
                this.child(no_verification_mark(cx))
            })
            .when(model.has_protection(cx), |this| {
                this.child(
                    Icon::new(if model.is_protected(cx) {
                        IconName::Lock
                    } else {
                        IconName::LockOpen
                    })
                    .xsmall()
                    .text_color(theme.muted_foreground),
                )
            })
            .when(problems > 0, |this| {
                this.child(
                    div()
                        .flex_none()
                        .px_1()
                        .rounded_sm()
                        .bg(lamp.opacity(0.2))
                        .text_size(CAPTION)
                        .text_color(theme.foreground)
                        .child(format::digits(problems)),
                )
            })
            .child(
                div()
                    .invisible()
                    .group_hover("cluster", |this| this.visible())
                    .when(is_active, |this| this.visible())
                    .child(
                        icon_button(
                            ("close-cluster", position),
                            IconName::X,
                            format!("Close {name}"),
                        )
                        .xsmall()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.ask_to_close_tab(position, window, cx);
                            },
                        )),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(position, window, cx)))
            // The middle button closes a tab, as in a browser.
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.ask_to_close_tab(position, window, cx)),
            )
            .tooltip(move |window, cx| Tooltip::new(description.clone()).build(window, cx))
    }

    fn render_namespaces(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = self
            .model(cx)
            .map(|model| model.read(cx).namespace_label())
            .unwrap_or_default();
        let picker = self.namespaces.clone();
        let shell = cx.weak_entity();
        Popover::new("namespaces")
            .anchor(gpui_kit::Anchor::TopRight)
            .open(picker.is_some())
            .on_open_change(move |is_open, window, cx| {
                // The window can be closed.
                let _ = shell.update(cx, |shell, cx| {
                    if *is_open != shell.namespaces.is_some() {
                        shell.toggle_namespaces(window, cx);
                    }
                });
            })
            .trigger(
                Button::new("select-namespaces")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Layers))
                    .label(label.clone())
                    .accessibility_label(format!("Namespaces: {label}"))
                    .dropdown_caret(true)
                    .tooltip_with_action(
                        "Select namespaces",
                        &SelectNamespaces,
                        Some(WINDOW_CONTEXT),
                    ),
            )
            .p_0()
            .content(move |_, _, _| div().children(picker.clone()))
    }

    /// Shows or hides the list of namespaces.
    pub(super) fn toggle_namespaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self
            .model(cx)
            .filter(|model| model.read(cx).api().is_some());
        self.namespaces = match model {
            Some(model) if self.namespaces.is_none() => {
                Some(NamespacePicker::open(model, cx.weak_entity(), window, cx))
            }
            _ => None,
        };
        cx.notify();
    }
}

/// Returns the state of a connection in words.
fn connection_label(connection: &Connection) -> &'static str {
    match connection {
        Connection::Off => "not connected",
        Connection::Connecting(_) => "connecting",
        Connection::Failed(_) => "not reachable",
        Connection::On(_) => "connected",
    }
}

/// Shows the state of a connection. Each state has its own shape.
fn connection_mark(connection: &Connection, is_interrupted: bool, color: Hsla, cx: &App) -> Div {
    let mark = div()
        .flex_none()
        .size_2p5()
        .flex()
        .items_center()
        .justify_center();
    match connection {
        Connection::Off => mark.child(div().size_2().rounded_full().border_1().border_color(color)),
        Connection::On(_) if is_interrupted => {
            mark.child(Icon::new(IconName::Unplug).xsmall().text_color(lamp(cx)))
        }
        Connection::On(_) => mark.child(div().size_2().rounded_full().bg(color)),
        Connection::Connecting(_) => mark.child(Spinner::new().xsmall()),
        Connection::Failed(_) => mark.child(
            Icon::new(IconName::TriangleAlert)
                .xsmall()
                .text_color(cx.theme().red),
        ),
    }
}

/// Shows whether the app refuses changes.
fn render_protection(model: &ClusterModel, cx: &App) -> Option<AnyElement> {
    if !model.has_protection(cx) || model.api().is_none() {
        return None;
    }
    let (icon, label, explanation) = match model.unlocked_until() {
        None => (
            IconName::Lock,
            "Protected".to_owned(),
            "Wheelhouse refuses all changes. Click to allow them for some time",
        ),
        Some(end) => {
            let seconds = end.duration_since(Timestamp::now()).as_secs();
            let minutes = seconds.max(0).unsigned_abs().div_ceil(60);
            (
                IconName::LockOpen,
                format!("Changes allowed for {minutes} min"),
                "Click to protect the cluster again",
            )
        }
    };
    let lamp = lamp(cx);
    Some(
        Button::new("protection")
            .outline()
            .small()
            .icon(Icon::new(icon).text_color(lamp))
            .label(label)
            .border_color(lamp.opacity(0.6))
            .bg(lamp.opacity(0.1))
            .tooltip(explanation)
            .on_click(dispatch(ToggleProtection))
            .into_any_element(),
    )
}
