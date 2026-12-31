//! The list of the objects of a type.

mod rows;
mod table;

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    ScrollStrategy, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div, px,
};
use jiff::Timestamp;
use wheelhouse_core::{
    Collection, Error, Namespaces, NodeUsage, Object, ObjectKey, ObjectRef, PodUsage, ResourceType,
    Row, Update, WatchState,
};
use wheelhouse_insight::{Health, Summary, summarize};

pub(super) use self::table::fit;
use self::table::{Entry, Layout, ListColumn, Load, Sort, Value};
use crate::{
    actions::{
        Confirm, CopyNames, Delete, ExtendNext, ExtendPrevious, LIST_CONTEXT, PageDown, PageUp,
        SelectAllRows, SelectFirst, SelectLast, SelectNext, SelectPrevious, ShowObjectCommands,
    },
    assets::IconName,
    format,
    model::{ClusterModel, KindId, kinds::plural},
    theme::TITLE,
    ui::{
        elements::{
            Placeholder, caption, copy, icon_button, interruption, plain, reading, state_shape,
        },
        object_commands::{self, ObjectCommand},
        selection::Selection,
    },
};

/// The number of rows that the page keys move.
const PAGE: isize = 20;
/// The time for which a changed row has another color.
const CHANGE_TIME: Duration = Duration::from_millis(800);
const SEARCH_WIDTH: f32 = 220.;
/// The narrowest place for the search and the button beside it in pixels.
const TOOLS_WIDTH: f32 = 180.;

/// Something that the window does for the list.
#[derive(Clone, Debug)]
pub enum ListEvent {
    /// The user selected one object.
    Selected(ObjectRef),
    /// The user asked for the details of an object.
    Opened(ObjectRef),
}

/// The words and the usage of an object. Their calculation reads the complete object,
/// so the list repeats it only for a changed object.
struct Derived {
    object: Arc<Object>,
    measured_at: Option<Timestamp>,
    summary: Option<Summary>,
    load: Option<Load>,
}

pub struct ListPage {
    model: Entity<ClusterModel>,
    resource: ResourceType,
    id: KindId,
    rows: Collection<Row>,
    derived: HashMap<ObjectKey, Derived>,
    entries: Vec<Entry>,
    shown: Vec<Entry>,
    columns: Vec<ListColumn>,
    layout: Layout,
    /// The width of the list at the previous drawing.
    width: Pixels,
    sort: Option<Sort>,
    health: Option<Health>,
    search: Entity<InputState>,
    selection: Selection<ObjectKey>,
    /// The times of the latest changes, for the color of the rows.
    changed_at: HashMap<ObjectKey, Instant>,
    /// The time of the last contact, if the connection is interrupted.
    interrupted_at: Option<Timestamp>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _watch: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ListEvent> for ListPage {}

impl Focusable for ListPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ListPage {
    pub fn new(
        model: Entity<ClusterModel>,
        resource: ResourceType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search a name or app=web"));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| this.rebuild(cx)),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.arrange(cx),
                InputEvent::PressEnter { .. } => {
                    this.focus.focus(window, cx);
                    this.step(0, false, cx);
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            id: KindId::of(&resource),
            model,
            resource,
            rows: Collection::default(),
            derived: HashMap::new(),
            entries: Vec::new(),
            shown: Vec::new(),
            columns: Vec::new(),
            layout: Layout::default(),
            width: px(0.),
            sort: None,
            health: None,
            search,
            selection: Selection::default(),
            changed_at: HashMap::new(),
            interrupted_at: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _watch: None,
            _subscriptions: subscriptions,
        };
        if this.id.kind == "Event" {
            this.sort = Some(Sort {
                value: Value::Age,
                is_descending: false,
            });
        }
        this.watch(cx);
        this
    }

    /// Watches the objects from the start, for example in other namespaces.
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(api) = model.api() else { return };
        let mut updates = api.watch_table(&self.resource, &model.query());
        self.rows = Collection::default();
        self.derived.clear();
        self.changed_at.clear();
        self.interrupted_at = None;
        self._watch = Some(cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
                    return;
                }
            }
        }));
        self.rebuild(cx);
    }

    fn apply(&mut self, update: Update<Row>, cx: &mut Context<Self>) {
        if *self.rows.state() == WatchState::Live {
            let now = Instant::now();
            self.changed_at
                .retain(|_, time| now.duration_since(*time) < CHANGE_TIME);
            let keys = update.changed.iter().map(|row| (row.key.clone(), now));
            self.changed_at.extend(keys);
        }
        match update.state {
            WatchState::Interrupted(_) => {
                self.interrupted_at.get_or_insert_with(Timestamp::now);
            }
            _ => self.interrupted_at = None,
        }
        self.rows.apply(update);
        let (id, count) = (self.id.clone(), self.rows.items().len());
        if *self.rows.state() == WatchState::Live {
            // The model informs this list, so the update must be complete before.
            let model = self.model.clone();
            cx.defer(move |cx| model.update(cx, |model, cx| model.set_count(id, count, cx)));
        }
        self.rebuild(cx);
    }

    /// Combines the rows of the API server with the words and the usage.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let model = self.model.read(cx);
        let usage = match (self.id.group.as_str(), self.id.kind.as_str()) {
            ("", "Pod") => Some(&model.usage().pods),
            ("", "Node") => Some(&model.usage().nodes),
            _ => None,
        };
        let is_node = self.id.kind == "Node";
        let mut derived = HashMap::with_capacity(self.derived.len());
        let mut entries = Vec::with_capacity(self.rows.items().len());
        for row in self.rows.items() {
            let object = model.object(&self.id, &row.key);
            let measurement = usage.and_then(|usage| usage.get(&row.key));
            let measured_at = measurement.and_then(|measurement| measurement.measured_at);
            let known = self.derived.remove(&row.key).filter(|known| {
                known.measured_at == measured_at
                    && object.is_some_and(|object| Arc::ptr_eq(object, &known.object))
            });
            let value = known.or_else(|| {
                let object = object?.clone();
                let summary = summarize(object.json(), now);
                let load = measurement.map(|measurement| {
                    if is_node {
                        let usage = NodeUsage::new(&object, [], Some(measurement));
                        Load {
                            used: usage.used.unwrap_or_default(),
                            requests: usage.requests,
                            limits: usage.capacity,
                        }
                    } else {
                        let usage = PodUsage::new(&object, Some(measurement));
                        Load {
                            used: usage.used.unwrap_or_default(),
                            requests: usage.requests,
                            limits: usage.limits,
                        }
                    }
                });
                Some(Derived {
                    summary: (!summary.text.is_empty()).then_some(summary),
                    object,
                    measured_at,
                    load,
                })
            });
            entries.push(Entry {
                row: row.clone(),
                summary: value.as_ref().and_then(|value| value.summary.clone()),
                load: value.as_ref().and_then(|value| value.load),
            });
            if let Some(value) = value {
                derived.insert(row.key.clone(), value);
            }
        }
        let has_several = match model.namespaces() {
            Namespaces::All => true,
            Namespaces::Some(names) => names.len() > 1,
        };
        self.layout = Layout {
            has_wide: self.layout.has_wide,
            has_namespace: self.resource.is_namespaced && has_several,
            has_state: entries.iter().any(|entry| entry.summary.is_some()),
            has_load: entries.iter().any(|entry| entry.load.is_some()),
            is_event: self.id.kind == "Event",
        };
        self.derived = derived;
        self.entries = entries;
        self.arrange(cx);
    }

    /// Applies the search, the state, and the order.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let previous = table::keys(&self.shown);
        let query = self.search.read(cx).value().to_string();
        self.shown = table::arrange(&self.entries, &query, self.health, self.sort);
        self.columns = table::columns(self.rows.columns(), &self.entries, self.layout);
        let order = table::keys(&self.shown);
        self.selection.update(&previous, &order);
        cx.notify();
    }

    pub fn find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    /// Removes the search, and then the selection. Returns whether the list changed.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let has_search = !self.search.read(cx).value().is_empty();
        if has_search {
            self.search
                .update(cx, |search, cx| search.set_value("", window, cx));
            self.arrange(cx);
        }
        let had_focus = !self.focus.is_focused(window);
        self.focus.focus(window, cx);
        has_search || had_focus
    }

    pub fn has_wide(&self) -> bool {
        self.layout.has_wide
    }

    /// Returns the names of the visible rows.
    #[cfg(test)]
    pub fn shown_names(&self) -> Vec<String> {
        let names = self.shown.iter().map(|entry| entry.row.key.name.clone());
        names.collect()
    }

    fn reference(&self, key: &ObjectKey) -> ObjectRef {
        ObjectRef {
            resource: self.resource.clone(),
            key: key.clone(),
        }
    }

    /// Returns the selected objects in the order of the list.
    pub fn selected(&self) -> Vec<ObjectRef> {
        let order = table::keys(&self.shown);
        let keys = self.selection.in_order(&order);
        keys.iter().map(|key| self.reference(key)).collect()
    }

    /// Selects one object, and scrolls to it.
    pub fn select(&mut self, key: &ObjectKey, cx: &mut Context<Self>) {
        self.selection.select(key.clone());
        self.reveal_cursor();
        cx.notify();
    }

    fn reveal_cursor(&self) {
        let cursor = self.selection.cursor();
        let position = self
            .shown
            .iter()
            .position(|entry| Some(&entry.row.key) == cursor);
        if let Some(position) = position {
            self.scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
        }
    }

    fn step(&mut self, distance: isize, extends: bool, cx: &mut Context<Self>) {
        let order = table::keys(&self.shown);
        self.selection.step(distance, extends, &order);
        self.reveal_cursor();
        self.announce(cx);
    }

    fn announce(&self, cx: &mut Context<Self>) {
        if let [object] = self.selected().as_slice() {
            cx.emit(ListEvent::Selected(object.clone()));
        }
        cx.notify();
    }

    fn open(&self, cx: &mut Context<Self>) {
        if let Some(key) = self.selection.cursor() {
            cx.emit(ListEvent::Opened(self.reference(key)));
        }
    }

    fn change_sort(&mut self, value: Value, cx: &mut Context<Self>) {
        self.sort = match self.sort {
            Some(sort) if sort.value == value && sort.is_descending => None,
            Some(sort) if sort.value == value => Some(Sort {
                value,
                is_descending: true,
            }),
            _ => Some(Sort {
                value,
                is_descending: false,
            }),
        };
        self.arrange(cx);
    }

    /// Shows the numbers of the states. A click shows only the objects in this state.
    fn render_healths(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let healths = table::healths(&self.entries);
        // One state does not help to find anything.
        let has_several = healths.len() > 1 || self.health.is_some();
        h_flex()
            .flex_wrap()
            .gap_1()
            .children(
                healths
                    .into_iter()
                    .filter(|_| has_several)
                    .map(|(health, count)| {
                        let (id, name) = match health {
                            Health::Bad => ("failing", "Failing"),
                            Health::Pending => ("waiting", "Waiting"),
                            Health::Good => ("working", "Working"),
                            Health::Off | Health::Unknown => ("off", "Off"),
                        };
                        let is_active = self.health == Some(health);
                        Button::new(id)
                            .ghost()
                            .small()
                            .selected(is_active)
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(state_shape(health, cx))
                                    .child(name)
                                    .child(caption(format::digits(count), cx)),
                            )
                            .accessibility_label(format!("{count} {name}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.health = (!is_active).then_some(health);
                                this.arrange(cx);
                            }))
                    }),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = plural(&self.resource);
        let (all, shown) = (self.entries.len(), self.shown.len());
        let count = if all == shown {
            format::digits(all)
        } else {
            format!("{} of {}", format::digits(shown), format::digits(all))
        };
        let has_wide = self.layout.has_wide;
        let can_be_wide = self.rows.columns().iter().any(|column| column.is_wide);
        let label = if has_wide {
            "Show fewer columns"
        } else {
            "Show all columns"
        };
        let wide_columns = can_be_wide.then(|| {
            icon_button("wide-columns", IconName::Columns3, label)
                .selected(has_wide)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.layout.has_wide = !this.layout.has_wide;
                    this.arrange(cx);
                }))
        });
        // The tools move to a second line in a narrow list.
        h_flex()
            .flex_none()
            .flex_wrap()
            .min_h_12()
            .gap_x_3()
            .gap_y_1()
            .px_4()
            .py_1p5()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        div()
                            .id("list-title")
                            .role(gpui_kit::Role::Heading)
                            .text_size(TITLE)
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(caption(count, cx)),
            )
            .child(self.render_healths(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(TOOLS_WIDTH))
                    .justify_end()
                    .gap_3()
                    .children(wide_columns)
                    .child(
                        div().w(px(SEARCH_WIDTH)).flex_shrink_1().child(
                            Input::new(&self.search)
                                .id("search-objects")
                                .small()
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).small()),
                        ),
                    ),
            )
    }

    /// Shows that the list is older than the cluster.
    fn render_interruption(&self, error: &Error, cx: &mut Context<Self>) -> impl IntoElement {
        let reconnect = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.model.update(cx, ClusterModel::reconnect);
        });
        div().flex_none().px_4().pb_2().child(interruption(
            "reconnect-list",
            self.interrupted_at,
            error,
            reconnect,
            cx,
        ))
    }

    /// Shows why the list has no rows.
    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let names = plural(&self.resource);
        let place = if self.resource.is_namespaced {
            format!(" in {}", self.model.read(cx).namespace_phrase())
        } else {
            String::new()
        };
        match self.rows.state() {
            WatchState::Loading => {
                reading(format!("Reading the {}…", names.to_lowercase()), cx).into_any_element()
            }
            WatchState::Interrupted(error) => {
                let retry = Button::new("retry-list")
                    .outline()
                    .label("Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.watch(cx)));
                let title = match error {
                    Error::Forbidden(_) => format!("You cannot list {names}{place}"),
                    _ => format!("Cannot read the {}", names.to_lowercase()),
                };
                Placeholder::new(IconName::Ban, title)
                    .explanation(plain(error))
                    .action(retry)
                    .render(cx)
                    .into_any_element()
            }
            WatchState::Live if self.entries.is_empty() => {
                Placeholder::new(IconName::Box, format!("No {names}{place}"))
                    .render(cx)
                    .into_any_element()
            }
            WatchState::Live => {
                Placeholder::new(IconName::Search, format!("No {names} match the search"))
                    .action(
                        Button::new("show-all")
                            .outline()
                            .label("Show all")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.health = None;
                                this.search
                                    .update(cx, |search, cx| search.set_value("", window, cx));
                                this.arrange(cx);
                            })),
                    )
                    .render(cx)
                    .into_any_element()
            }
        }
    }

    fn copy_names(&self, window: &mut Window, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .selected()
            .iter()
            .map(|object| object.name().to_owned())
            .collect();
        if !names.is_empty() {
            let label = if names.len() == 1 {
                "the name"
            } else {
                "the names"
            };
            copy(names.join("\n"), label, window, cx);
        }
    }
}

impl Render for ListPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let interruption = match self.rows.state() {
            WatchState::Interrupted(error) if !self.entries.is_empty() => Some(error.clone()),
            _ => None,
        };
        let interruption =
            interruption.map(|error| self.render_interruption(&error, cx).into_any_element());
        let content = if self.shown.is_empty() {
            self.render_empty(cx)
        } else {
            self.render_rows(window, cx).into_any_element()
        };
        v_flex()
            .key_context(LIST_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, false, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, false, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.step(-(this.shown.len() as isize), false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.step(this.shown.len() as isize, false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAllRows, _, cx| {
                let order = table::keys(&this.shown);
                this.selection.select_all(&order);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.open(cx)))
            .on_action(cx.listener(|this, _: &CopyNames, window, cx| {
                this.copy_names(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowObjectCommands, window, cx| {
                object_commands::choose(&this.model, &this.selected(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                ObjectCommand::Delete.run(&this.model, &this.selected(), window, cx);
            }))
            .child(self.render_toolbar(cx))
            .children(interruption)
            .child(div().flex_1().min_h_0().child(content))
    }
}
