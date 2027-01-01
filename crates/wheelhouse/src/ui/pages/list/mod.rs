//! The list of the objects of a type.

mod rows;
mod table;

use std::{
    collections::HashMap,
    mem,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    ScrollStrategy, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    base::{
        SelectionChange,
        actions::{
            ExtendSelectionDown, ExtendSelectionPageDown, ExtendSelectionPageUp, ExtendSelectionUp,
            SelectDown, SelectPageDown, SelectPageUp, SelectUp,
        },
    },
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, SelectAll},
        table::{TableEvent, TableState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Timestamp;
use wheelhouse_core::{
    Collection, Error, Namespaces, NodeUsage, Object, ObjectKey, ObjectRef, PodUsage, ResourceType,
    Row, Update, WatchState,
};
use wheelhouse_insight::{Health, Summary, summarize};

pub(super) use self::table::fit;
use self::{
    rows::Rows,
    table::{Entry, Layout, ListColumn, Load, Sort, Value},
};
use crate::{
    actions::{Confirm, CopyNames, Delete, LIST_CONTEXT, ShowObjectCommands},
    assets::IconName,
    format,
    model::{ClusterModel, KindId, kinds::plural},
    theme::TITLE,
    ui::{
        data_table,
        elements::{
            button_caption, caption, copy, empty, empty_actions, explained, icon_button,
            interruption, measure_width, plain, reading, state_shape,
        },
        object_commands::{self, ObjectCommand},
    },
};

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
    /// The latest rows of the cluster. The table can still have the earlier ones.
    rows: Collection<Row>,
    /// Whether the rows, the words, or the usage are newer than the table.
    is_stale: bool,
    derived: HashMap<ObjectKey, Derived>,
    entries: Vec<Entry>,
    /// The rows of the table. Each number of a row refers to them.
    shown: Rc<[Entry]>,
    /// All columns, also the ones that do not fit.
    columns: Vec<ListColumn>,
    layout: Layout,
    /// The width of the list at the previous drawing.
    width: Pixels,
    /// The width and the size of the text that the visible columns fit.
    fitted: (Pixels, Pixels),
    sort: Option<Sort>,
    health: Option<Health>,
    search: Entity<InputState>,
    table: Entity<TableState<Rows>>,
    /// The number of selected rows after the latest change of the selection, also the ones that
    /// a new reading has not returned yet.
    selected_count: usize,
    /// The position of the selected row that disappeared.
    gap: Option<usize>,
    /// Whether the app changes the selection, and not the user.
    is_quiet: bool,
    /// The time of the last contact, if the connection is interrupted.
    interrupted_at: Option<Timestamp>,
    /// How often the list combined all rows.
    #[cfg(test)]
    pub combinations: usize,
    /// The focus of the table. The page keeps it while the list has no rows.
    focus: FocusHandle,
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
        let rows = Rows::new(cx.weak_entity(), model.clone(), window);
        let table =
            cx.new(|cx| data_table::state(TableState::new(rows, window, cx)).multiple(true));
        let selection = table.read(cx).selection_events().clone();
        let subscriptions = vec![
            cx.subscribe(&table, |this, _, event, cx| this.handle_table(event, cx)),
            cx.subscribe(&selection, |this, _, _: &SelectionChange, cx| {
                this.remember_selection(cx);
            }),
            cx.observe(&model, |this, _, cx| this.invalidate(cx)),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.arrange(cx),
                InputEvent::PressEnter { .. } => {
                    this.focus.focus(window, cx);
                    let row = this.table.read(cx).selected_row().unwrap_or(0);
                    this.select_row(row, cx);
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            id: KindId::of(&resource),
            model,
            resource,
            rows: Collection::default(),
            is_stale: true,
            derived: HashMap::new(),
            entries: Vec::new(),
            shown: Rc::default(),
            columns: Vec::new(),
            layout: Layout::default(),
            width: px(0.),
            fitted: (px(0.), window.rem_size()),
            sort: None,
            health: None,
            search,
            focus: table.focus_handle(cx),
            table,
            selected_count: 0,
            gap: None,
            is_quiet: false,
            interrupted_at: None,
            #[cfg(test)]
            combinations: 0,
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
        self.interrupted_at = None;
        self._watch = Some(cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
                    return;
                }
            }
        }));
        self.invalidate(cx);
    }

    /// Lets the next drawing combine the rows again.
    ///
    /// The table identifies a clicked row by its number. Until the next drawing, a click still
    /// belongs to the rows on the screen, so an update must not change the rows of the table
    /// before.
    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.is_stale = true;
        cx.notify();
    }

    /// Keeps an update for the next drawing.
    pub fn apply(&mut self, update: Update<Row>, cx: &mut Context<Self>) {
        if *self.rows.state() == WatchState::Live {
            let now = Instant::now();
            let keys = update.changed.iter().map(|row| (row.key.clone(), now));
            self.table.update(cx, |table, _| {
                let changed_at = &mut table.delegate_mut().changed_at;
                changed_at.retain(|_, time| now.duration_since(*time) < CHANGE_TIME);
                changed_at.extend(keys);
            });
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
        self.invalidate(cx);
    }

    /// Combines the rows of the API server with the words and the usage.
    fn combine(&mut self, cx: &App) {
        #[cfg(test)]
        {
            self.combinations += 1;
        }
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
        let mut earlier = mem::take(&mut self.entries).into_iter().peekable();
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
            entries.push(Entry::new(
                row.clone(),
                table::known_id(&mut earlier, row),
                value.as_ref().and_then(|value| value.summary.clone()),
                value.as_ref().and_then(|value| value.load),
            ));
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
    }

    /// Gives the table the updates since the previous drawing.
    pub fn take_updates(&mut self, cx: &mut Context<Self>) {
        if self.is_stale {
            self.arrange(cx);
        }
    }

    /// Gives the table the latest rows after the search, the state, and the order.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let is_update = mem::take(&mut self.is_stale);
        if is_update {
            self.combine(cx);
        }
        let query = self.search.read(cx).value().to_string();
        let shown = table::arrange(&self.entries, &query, self.health, self.sort).into();
        let earlier = mem::replace(&mut self.shown, shown);
        if is_update {
            self.gap = self
                .gap
                .map(|gap| table::follow(gap, &earlier, &self.shown));
        }
        self.columns = table::columns(self.rows.columns(), &self.entries, self.layout);
        let previous = self.table.read(cx).selected_row();
        let (shown, sort, columns) = (self.shown.clone(), self.sort, self.fitting_columns());
        data_table::update(&self.table, cx, |rows| {
            rows.shown = shown;
            rows.sort = sort;
            rows.columns = columns;
        });
        if self.is_complete() {
            self.forget_missing(previous, &earlier, cx);
        }
        cx.notify();
    }

    /// Returns whether a selected object without a row disappeared. A new reading starts without
    /// rows, and the selected ones return. An interruption can end the reading before the first
    /// row, but otherwise the rows of the last contact stay.
    fn is_complete(&self) -> bool {
        match self.rows.state() {
            WatchState::Loading => false,
            WatchState::Interrupted(_) => !self.rows.items().is_empty(),
            WatchState::Live => true,
        }
    }

    /// Removes the rows that disappeared from the selection. A row that returns under the
    /// same name can be another object, and must not be selected without the user.
    fn forget_missing(
        &mut self,
        previous: Option<usize>,
        earlier: &[Entry],
        cx: &mut Context<Self>,
    ) {
        // The table reads the keys of all rows to find the selected ones.
        if self.selected_count == 0 {
            return;
        }
        let selected = self.table.read(cx).selected_rows(cx);
        if selected.len() < self.selected_count {
            if selected.is_empty() {
                self.gap = previous.map(|row| table::follow(row, earlier, &self.shown));
            }
            self.change_quietly(|this, cx| this.select_rows(selected, cx), cx);
        }
    }

    /// Returns the columns that fit into the width of the list.
    fn fitting_columns(&self) -> Vec<ListColumn> {
        let (width, text_size) = self.fitted;
        if width == px(0.) {
            return self.columns.clone();
        }
        let width = (width - data_table::EDGES) / text_size;
        table::fitting(&self.columns, &self.entries, width)
    }

    /// Selects the columns again after a change of the width or of the size of the text.
    fn fit_columns(&mut self, fitted: (Pixels, Pixels), cx: &mut Context<Self>) {
        self.fitted = fitted;
        let columns = self.fitting_columns();
        data_table::update(&self.table, cx, |rows| {
            rows.columns = columns;
            rows.text_size = fitted.1;
        });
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

    #[cfg(test)]
    pub fn shown_row(&self, row: usize) -> Arc<Row> {
        self.shown[row].row.clone()
    }

    /// Returns the texts that identify the visible rows in the table.
    #[cfg(test)]
    pub fn shown_ids(&self) -> Vec<gpui_kit::SharedString> {
        self.shown.iter().map(|entry| entry.id.clone()).collect()
    }

    /// Returns how often the table read the key of a row.
    #[cfg(test)]
    pub fn key_reads(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().key_reads.get()
    }

    /// Returns the row with the open menu.
    #[cfg(test)]
    pub fn marked_row(&self, cx: &App) -> Option<usize> {
        self.table.read(cx).right_clicked_row()
    }

    fn reference(&self, key: &ObjectKey) -> ObjectRef {
        ObjectRef {
            resource: self.resource.clone(),
            key: key.clone(),
        }
    }

    /// Returns the selected objects in the order of the list.
    pub fn selected(&self, cx: &App) -> Vec<ObjectRef> {
        let rows = self.table.read(cx).selected_rows(cx);
        rows.into_iter()
            .filter_map(|row| Some(self.reference(&self.shown.get(row)?.row.key)))
            .collect()
    }

    /// Selects one object, and scrolls to it. The list does not tell the window.
    pub fn select(&mut self, key: &ObjectKey, cx: &mut Context<Self>) {
        // The object can be a part of an update that the table does not have yet.
        self.take_updates(cx);
        self.gap = None;
        let row = self.shown.iter().position(|entry| entry.row.key == *key);
        self.change_quietly(
            |this, cx| match row {
                Some(row) => this.select_row(row, cx),
                None => this.select_rows(Vec::new(), cx),
            },
            cx,
        );
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if row >= self.shown.len() {
            return;
        }
        self.table.update(cx, |table, cx| {
            table.set_selected_row(row, cx);
            table
                .vertical_scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
        });
    }

    /// Selects rows. The row that the keyboard moves stays the same if it is one of them.
    fn select_rows(&mut self, mut rows: Vec<usize>, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            // The table moves the last one with the keyboard.
            if let Some(lead) = table.selected_row()
                && let Some(position) = rows.iter().position(|row| *row == lead)
            {
                rows.remove(position);
                rows.push(lead);
            }
            table.set_selected_rows(rows, cx);
        });
    }

    /// Changes the selection without an event for the window.
    fn change_quietly(
        &mut self,
        change: impl FnOnce(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        self.is_quiet = true;
        change(self, cx);
        // The events of the table arrive before.
        let list = cx.entity();
        cx.defer(move |cx| list.update(cx, |this, _| this.is_quiet = false));
    }

    fn handle_table(&mut self, event: &TableEvent, cx: &mut Context<Self>) {
        match event {
            TableEvent::SelectRow(_) if !self.is_quiet => {
                self.gap = None;
                if let [object] = self.selected(cx).as_slice() {
                    cx.emit(ListEvent::Selected(object.clone()));
                }
            }
            TableEvent::DoubleClickedRow(_) => self.open(cx),
            _ => {}
        }
    }

    /// Keeps the selected objects for the menu of the table.
    fn remember_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected(cx);
        self.selected_count = if self.is_complete() {
            selected.len()
        } else {
            // The other selected rows can still return.
            self.selected_count.max(selected.len())
        };
        self.table
            .update(cx, |table, _| table.delegate_mut().selected = selected);
    }

    /// Continues at the position of a row that disappeared. Without such a row, the table
    /// handles the key.
    fn resume<A>(&mut self, _: &A, window: &mut Window, cx: &mut Context<Self>) {
        // An open menu is a part of the table, and has the focus.
        if !self.focus.is_focused(window) {
            return;
        }
        let position = self.gap.take();
        if let Some((position, last)) = position.zip(self.shown.len().checked_sub(1)) {
            self.select_row(position.min(last), cx);
            cx.stop_propagation();
        }
    }

    fn open(&self, cx: &mut Context<Self>) {
        let row = self.table.read(cx).selected_row();
        if let Some(entry) = row.and_then(|row| self.shown.get(row)) {
            cx.emit(ListEvent::Opened(self.reference(&entry.row.key)));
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
                        let count = format::digits(count);
                        Button::new(id)
                            .ghost()
                            .small()
                            .selected(is_active)
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(state_shape(health, cx))
                                    .child(name)
                                    .child(button_caption(count.clone(), cx)),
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
                            .aria_label(title.clone())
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

    fn render_table(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let measure = measure_width(
            cx.entity(),
            |list| list.width,
            |list, width| list.width = width,
        );
        div()
            .relative()
            .size_full()
            .child(measure)
            // GPUI Kit would also select the objects that arrive later.
            .capture_action(cx.listener(|this, _: &SelectAll, _, cx| {
                cx.stop_propagation();
                this.select_rows((0..this.shown.len()).collect(), cx);
            }))
            .capture_action(cx.listener(Self::resume::<SelectDown>))
            .capture_action(cx.listener(Self::resume::<SelectUp>))
            .capture_action(cx.listener(Self::resume::<SelectPageDown>))
            .capture_action(cx.listener(Self::resume::<SelectPageUp>))
            .capture_action(cx.listener(Self::resume::<ExtendSelectionDown>))
            .capture_action(cx.listener(Self::resume::<ExtendSelectionUp>))
            .capture_action(cx.listener(Self::resume::<ExtendSelectionPageDown>))
            .capture_action(cx.listener(Self::resume::<ExtendSelectionPageUp>))
            .child(data_table::table(
                &self.table,
                plural(&self.resource),
                window,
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
                explained(IconName::Ban, title, plain(error))
                    .content(empty_actions(retry))
                    .into_any_element()
            }
            WatchState::Live if self.entries.is_empty() => {
                empty(IconName::Box, format!("No {names}{place}")).into_any_element()
            }
            WatchState::Live => empty(IconName::Search, format!("No {names} match the search"))
                .content(empty_actions(
                    Button::new("show-all")
                        .outline()
                        .label("Show all")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.health = None;
                            this.search
                                .update(cx, |search, cx| search.set_value("", window, cx));
                            this.arrange(cx);
                        })),
                ))
                .into_any_element(),
        }
    }

    fn copy_names(&self, window: &mut Window, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .selected(cx)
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
        // The table draws after the page, so the screen and the table get the same rows.
        self.take_updates(cx);
        let interruption = match self.rows.state() {
            WatchState::Interrupted(error) if !self.entries.is_empty() => Some(error.clone()),
            _ => None,
        };
        let interruption =
            interruption.map(|error| self.render_interruption(&error, cx).into_any_element());
        let fitted = (self.width, window.rem_size());
        if self.fitted != fitted {
            let list = cx.entity();
            cx.defer(move |cx| list.update(cx, |this, cx| this.fit_columns(fitted, cx)));
        }
        let is_empty = self.shown.is_empty();
        let content = if is_empty {
            self.render_empty(cx)
        } else {
            self.render_table(window, cx).into_any_element()
        };
        v_flex()
            .key_context(LIST_CONTEXT)
            .when(is_empty, |this| this.track_focus(&self.focus))
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.open(cx)))
            .on_action(cx.listener(|this, _: &CopyNames, window, cx| {
                this.copy_names(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowObjectCommands, window, cx| {
                object_commands::choose(&this.model, &this.selected(cx), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                ObjectCommand::Delete.run(&this.model, &this.selected(cx), window, cx);
            }))
            .child(self.render_toolbar(cx))
            .children(interruption)
            .child(div().flex_1().min_h_0().child(content))
    }
}
