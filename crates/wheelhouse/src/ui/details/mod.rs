//! The details of one object at the right side of the window.

mod containers;
mod events;
mod overview;
mod relations;
mod shell;
mod usage;
mod values;
mod yaml;

use std::sync::Arc;

use futures_util::StreamExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
        button::Button,
        h_flex,
        menu::DropdownMenu as _,
        tab::{Tab, TabBar},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};
use jiff::Timestamp;
use wheelhouse_core::{Collection, Control, Event, Object, ObjectRef, Query, WatchState};
use wheelhouse_insight::{Summary, summarize};

pub use self::overview::object_link;
use self::{shell::ShellForm, yaml::YamlView};
use crate::{
    assets::IconName,
    model::{
        ClusterModel, DetailTab, KindId, Loaded,
        kinds::{containers, has_logs, to_insight},
    },
    theme::{BODY, CAPTION, TITLE, health_color},
    ui::{
        elements::{Placeholder, caption, icon_button, plain, reading, scroll_area, state_shape},
        log_view::{LogEvent, LogView},
        object_commands::{self, ObjectCommand},
        shell_view::ShellRequest,
    },
};

/// Something that the window does for the details.
#[derive(Clone)]
pub enum DetailsEvent {
    Close,
    /// Moves a log to the area at the bottom of the window.
    KeepLog(Entity<LogView>),
    OpenShell(ShellRequest),
}

pub struct DetailsPanel {
    model: Entity<ClusterModel>,
    object: ObjectRef,
    tab: DetailTab,
    state: Collection<Object>,
    /// The latest form of the object. It stays after the deletion.
    latest: Option<Arc<Object>>,
    is_deleted: bool,
    events: Loaded<Vec<Event>>,
    /// The parts of the overview that the user opened.
    open_parts: Vec<SharedString>,
    yaml: Option<Entity<YamlView>>,
    log: Option<(Entity<LogView>, Subscription)>,
    shell: Option<(Entity<ShellForm>, Subscription)>,
    /// The container whose log before its last restart appears first.
    crashed: Option<String>,
    /// The key of the secret value that the user looks at.
    shown_value: Option<String>,
    scroll: ScrollHandle,
    _watch: Option<Task<()>>,
    _events: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<DetailsEvent> for DetailsPanel {}

impl DetailsPanel {
    pub fn new(
        model: Entity<ClusterModel>,
        object: ObjectRef,
        tab: DetailTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&model, |_, _, cx| cx.notify());
        let mut this = Self {
            model,
            object,
            tab,
            state: Collection::default(),
            latest: None,
            is_deleted: false,
            events: Loaded::Reading,
            open_parts: Vec::new(),
            yaml: None,
            log: None,
            shell: None,
            crashed: None,
            shown_value: None,
            scroll: ScrollHandle::new(),
            _watch: None,
            _events: None,
            _subscription: subscription,
        };
        this.watch(window, cx);
        this
    }

    pub fn object(&self) -> &ObjectRef {
        &self.object
    }

    pub fn tab(&self) -> DetailTab {
        self.tab
    }

    /// Returns whether the user changed the YAML and did not apply it.
    pub fn has_changes(&self, cx: &App) -> bool {
        self.yaml
            .as_ref()
            .is_some_and(|yaml| yaml.read(cx).has_changes(cx))
    }

    /// Discards the YAML of the user.
    pub fn discard_changes(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(yaml) = &self.yaml {
            yaml.update(cx, |yaml, cx| yaml.reset(window, cx));
        }
    }

    /// Follows the changes of the object. A new call uses the present connection.
    pub fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(api) = self.model.read(cx).api() else {
            return;
        };
        let mut updates = api.watch_objects(&self.object.resource, &Query::object(&self.object));
        self._watch = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.next().await {
                let updated = this.update_in(cx, |this, window, cx| {
                    this.state.apply(update);
                    match this.state.items().first() {
                        Some(object) => {
                            this.latest = Some(object.clone());
                            this.is_deleted = false;
                        }
                        None => this.is_deleted = this.latest.is_some(),
                    }
                    this.read_events(cx);
                    this.select_tab(this.tab, window, cx);
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
    }

    /// Reads the events again after each change, because an event often explains it.
    fn read_events(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(object)) = (self.model.read(cx).api(), self.latest.clone()) else {
            return;
        };
        let work = cx.background_spawn(async move { api.events(&object, &Control::default()) });
        self._events = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            // The panel can show another object.
            let _ = this.update(cx, |this, cx| {
                this.events = match result {
                    Ok(mut events) => {
                        events.sort_by_key(|event| std::cmp::Reverse(event.last_at));
                        Loaded::Ready(events)
                    }
                    Err(error) => Loaded::Failed(error),
                };
                cx.notify();
            });
        }));
    }

    /// Returns the parts that the object has.
    fn tabs(&self) -> Vec<(DetailTab, &'static str)> {
        let resource = &self.object.resource;
        let is_event = resource.kind == "Event";
        let mut tabs = vec![(DetailTab::Overview, "Overview")];
        if has_logs(resource) {
            tabs.push((DetailTab::Logs, "Logs"));
        }
        if resource.kind == "Pod" && resource.group.is_empty() {
            tabs.push((DetailTab::Shell, "Shell"));
        }
        tabs.push((DetailTab::Yaml, "YAML"));
        if !is_event {
            tabs.push((DetailTab::Events, "Events"));
            tabs.push((DetailTab::Relations, "Relations"));
        }
        tabs
    }

    pub fn select_tab(&mut self, tab: DetailTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if let (DetailTab::Yaml, Some(object)) = (tab, self.latest.clone()) {
            match &self.yaml {
                Some(view) => view.update(cx, |view, cx| view.show(object, window, cx)),
                None => {
                    let (model, reference) = (self.model.clone(), self.object.clone());
                    self.yaml =
                        Some(cx.new(|cx| YamlView::new(model, reference, object, window, cx)));
                }
            }
        }
        if let (DetailTab::Logs, Some(object), None) = (tab, &self.latest, &self.log) {
            let names = containers(object.json());
            let (model, reference) = (self.model.clone(), self.object.clone());
            let crashed = self.crashed.take();
            let log = cx.new(|cx| LogView::new(model, reference, names, crashed, window, cx));
            let events = cx.subscribe(&log, |this, _, event, cx| match event {
                LogEvent::Keep => {
                    if let Some((log, _)) = this.log.take() {
                        cx.emit(DetailsEvent::KeepLog(log));
                    }
                    this.tab = DetailTab::Overview;
                    cx.notify();
                }
            });
            self.log = Some((log, events));
        }
        if let (DetailTab::Shell, Some(object), None) = (tab, &self.latest, &self.shell) {
            let names = containers(object.json());
            let (model, pod) = (self.model.clone(), self.object.clone());
            let form = cx.new(|cx| ShellForm::new(model, pod, names, window, cx));
            let events = cx.subscribe(&form, |_, _, request: &ShellRequest, cx| {
                cx.emit(DetailsEvent::OpenShell(request.clone()));
            });
            self.shell = Some((form, events));
        }
        cx.notify();
    }

    /// Shows the log of a container before its last restart.
    pub fn show_crash(&mut self, container: &str, window: &mut Window, cx: &mut Context<Self>) {
        match &self.log {
            Some((log, _)) => log.update(cx, |log, cx| log.show_crash(container, cx)),
            None => self.crashed = Some(container.to_owned()),
        }
        self.select_tab(DetailTab::Logs, window, cx);
    }

    #[cfg(test)]
    pub fn shown_value(&self) -> Option<&str> {
        self.shown_value.as_deref()
    }

    /// Returns the visible log.
    pub fn log(&self) -> Option<&Entity<LogView>> {
        let (log, _) = self.log.as_ref()?;
        (self.tab == DetailTab::Logs).then_some(log)
    }

    /// Opens or closes a part of the overview.
    fn toggle(&mut self, part: &SharedString, cx: &mut Context<Self>) {
        if self.open_parts.contains(part) {
            self.open_parts.retain(|open| open != part);
        } else {
            self.open_parts.push(part.clone());
        }
        cx.notify();
    }

    fn is_open(&self, part: &str) -> bool {
        self.open_parts.iter().any(|open| open.as_ref() == part)
    }

    fn summary(&self) -> Option<Summary> {
        let object = self.latest.as_ref()?;
        let summary = summarize(object.json(), Timestamp::now());
        (!summary.text.is_empty()).then_some(summary)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let object = &self.object;
        let place = match object.namespace() {
            Some(namespace) => format!("{} in {namespace}", object.resource.kind),
            None => object.resource.kind.clone(),
        };
        let state = if self.is_deleted {
            Some(caption("Deleted", cx))
        } else {
            self.summary().map(|summary| {
                h_flex()
                    .gap_1p5()
                    .text_size(BODY)
                    .text_color(health_color(summary.health, cx))
                    .child(state_shape(summary.health, cx))
                    .child(summary.text)
            })
        };
        v_flex()
            .flex_none()
            .gap_1()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(caption(place, cx).flex_1().min_w_0().truncate())
                    .child(
                        icon_button("close-details", IconName::X, "Close the details")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailsEvent::Close))),
                    ),
            )
            .child(
                div()
                    .id("details-title")
                    .role(Role::Heading)
                    .text_size(TITLE)
                    .font_semibold()
                    .line_height(gpui_kit::relative(1.25))
                    .child(object.name().to_owned()),
            )
            .children(state)
            .when(!self.is_deleted, |this| {
                this.child(self.render_commands(cx))
            })
    }

    /// Shows the most useful changes, and a menu with all commands.
    fn render_commands(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let objects = [self.object.clone()];
        let model = self.model.read(cx);
        let buttons = ObjectCommand::main(&self.object, model)
            .into_iter()
            .map(|command| {
                let obstacle = command.obstacle(&objects, model, cx);
                let (model, objects) = (self.model.clone(), objects.clone());
                Button::new(command.label())
                    .outline()
                    .small()
                    .label(command.label())
                    .disabled(obstacle.is_some())
                    .when_some(obstacle, Button::tooltip)
                    .on_click(move |_, window, cx| command.run(&model, &objects, window, cx))
            })
            .collect::<Vec<_>>();
        let model = self.model.clone();
        h_flex().gap_2().pt_1p5().children(buttons).child(
            Button::new("more-commands")
                .outline()
                .small()
                .label("More")
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, cx| {
                    object_commands::menu(menu, &model, &objects, cx)
                }),
        )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs();
        let selected = tabs.iter().position(|(tab, _)| *tab == self.tab);
        let bar = TabBar::new("detail-tabs")
            .underline()
            .small()
            .px_2()
            .selected_index(selected.unwrap_or(0))
            .children(tabs.iter().map(|(_, label)| Tab::new().label(*label)));
        div()
            .flex_none()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                bar.on_click(cx.listener(move |this, index: &usize, window, cx| {
                    if let Some((tab, _)) = tabs.get(*index) {
                        this.select_tab(*tab, window, cx);
                    }
                })),
            )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(object) = self.latest.clone() else {
            return match self.state.state() {
                WatchState::Loading => reading("Reading the details…", cx).into_any_element(),
                WatchState::Interrupted(error) => {
                    Placeholder::new(IconName::Ban, "Cannot read the details")
                        .explanation(plain(error))
                        .render(cx)
                        .into_any_element()
                }
                WatchState::Live => Placeholder::new(IconName::Box, "The object does not exist")
                    .explanation("Another person or a program can have deleted it.")
                    .render(cx)
                    .into_any_element(),
            };
        };
        let area = |content: AnyElement| {
            scroll_area("details", &self.scroll, |area| area.child(content)).into_any_element()
        };
        match self.tab {
            DetailTab::Overview => area(self.render_overview(&object, cx)),
            DetailTab::Events => match &self.events {
                Loaded::Reading => reading("Reading the events…", cx).into_any_element(),
                Loaded::Failed(error) => Placeholder::new(IconName::Ban, "Cannot read the events")
                    .explanation(plain(error))
                    .render(cx)
                    .into_any_element(),
                Loaded::Ready(events) if events.is_empty() => {
                    Placeholder::new(IconName::List, "No events")
                        .explanation("The cluster forgets an event after about an hour.")
                        .render(cx)
                        .into_any_element()
                }
                Loaded::Ready(events) => area(events::render(events, cx)),
            },
            DetailTab::Yaml => match &self.yaml {
                Some(view) => view.clone().into_any_element(),
                None => div().into_any_element(),
            },
            DetailTab::Relations => area(relations::render(
                &to_insight(&self.object),
                &self.model,
                cx,
            )),
            DetailTab::Logs => match &self.log {
                Some((log, _)) => log.clone().into_any_element(),
                None => div().into_any_element(),
            },
            DetailTab::Shell => match &self.shell {
                Some((form, _)) => area(form.clone().into_any_element()),
                None => div().into_any_element(),
            },
        }
    }
}

impl Render for DetailsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(cx);
        v_flex()
            .id("details-panel")
            .test_support()
            .size_full()
            .bg(cx.theme().background)
            .when(self.is_deleted, |this| this.opacity(0.7))
            .child(self.render_header(cx))
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().text_size(CAPTION).child(content))
    }
}

/// Returns the identity of the type of an object.
fn kind_id(object: &Object) -> KindId {
    let group = object
        .api_version()
        .split_once('/')
        .map_or("", |(group, _)| group);
    KindId::new(group, object.kind())
}
