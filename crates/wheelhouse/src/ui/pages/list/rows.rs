//! The visible rows of a list.

use std::{collections::HashMap, rc::Rc, time::Instant};

use gpui_kit::{
    Animation, AnimationExt as _, App, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, WeakEntity, Window,
    base::SelectionKey,
    component::{
        ActiveTheme as _, Icon, Sizable as _, h_flex,
        menu::PopupMenu,
        table::{Column, TableDelegate, TableState},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Timestamp;
use wheelhouse_core::{ObjectKey, ObjectRef};

use super::{
    CHANGE_TIME, ListPage,
    table::{Entry, ListColumn, Load, Sort, Value},
};
use crate::{
    assets::IconName,
    model::ClusterModel,
    theme::{BODY, CAPTION, health_color},
    ui::{
        data_table::{self, cell, text},
        elements::{limit_warning, load_bar, state_shape},
        object_commands,
    },
};

/// The width of a bar in pixels.
const BAR: f32 = 36.;

/// The content of the table.
pub(super) struct Rows {
    page: WeakEntity<ListPage>,
    model: Entity<ClusterModel>,
    pub shown: Rc<[Entry]>,
    /// The columns that fit into the width of the list.
    pub columns: Vec<ListColumn>,
    pub sort: Option<Sort>,
    /// The size of the text, which decides the widths of the columns.
    pub text_size: Pixels,
    /// The times of the latest changes, for the color of the rows.
    pub changed_at: HashMap<ObjectKey, Instant>,
    /// The selected objects. The table cannot tell them while it creates a menu.
    pub selected: Vec<ObjectRef>,
    /// How often the table read the key of a row.
    #[cfg(test)]
    pub key_reads: std::cell::Cell<usize>,
}

impl Rows {
    pub fn new(page: WeakEntity<ListPage>, model: Entity<ClusterModel>, window: &Window) -> Self {
        Self {
            page,
            model,
            shown: Rc::default(),
            columns: Vec::new(),
            sort: None,
            text_size: window.rem_size(),
            changed_at: HashMap::new(),
            selected: Vec::new(),
            #[cfg(test)]
            key_reads: std::cell::Cell::default(),
        }
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.shown.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        let column = &self.columns[index];
        let width = column.width.map(|width| self.text_size * width);
        let count = self.columns.len();
        data_table::column(column.title.clone(), width, index, count, self.text_size)
    }

    fn fill_column(&self, index: usize, _: &App) -> bool {
        self.columns[index].width.is_none()
    }

    /// Shows a header that changes the order. The control of GPUI Kit is only a small icon,
    /// it needs space in each column, and its first press selects the descending order.
    fn render_th(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let hover = theme.list_hover;
        let column = &self.columns[index];
        let (value, title) = (column.value, column.title.clone());
        let explanation = column.explanation.clone();
        let sort = self.sort.filter(|sort| sort.value == value);
        let (icon, order) = match sort {
            Some(sort) if sort.is_descending => (Some(IconName::ChevronDown), ", now descending"),
            Some(_) => (Some(IconName::ChevronUp), ", now ascending"),
            None => (None, ""),
        };
        let page = self.page.clone();
        cell(value.is_number())
            .id(("column", index))
            .test_support()
            .role(Role::Button)
            .aria_label(format!("Sort by {title}{order}"))
            .h_6()
            .gap_1()
            .rounded(theme.radius / 2.)
            .text_size(CAPTION)
            .hover(|this| this.bg(hover))
            .child(text(title))
            .children(icon.map(|icon| Icon::new(icon).xsmall()))
            .when(!explanation.is_empty(), |this| {
                this.tooltip(move |window, cx| Tooltip::new(explanation.clone()).build(window, cx))
            })
            .on_click(move |_, _, cx| {
                // The page can close before the click arrives.
                let _ = page.update(cx, |page, cx| page.change_sort(value, cx));
            })
    }

    fn render_tr(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let row = &self.shown[index].row;
        let changed_at = self.changed_at.get(&row.key);
        let changed_at =
            changed_at.filter(|time| time.elapsed() < CHANGE_TIME && !cx.reduce_motion());
        div()
            .id(("row", index))
            .text_size(BODY)
            .when(row.is_deleting, |this| this.opacity(0.6))
            .children(changed_at.map(|time| flash(*time, cx.theme().accent)))
    }

    fn context_menu(
        &mut self,
        index: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let Some((entry, page)) = self.shown.get(index).zip(self.page.upgrade()) else {
            return menu;
        };
        let key = &entry.row.key;
        if self.selected.iter().any(|object| object.key == *key) {
            return object_commands::menu(menu, &self.model, &self.selected, cx);
        }
        let object = page.read(cx).reference(key);
        object_commands::menu(menu, &self.model, &[object], cx)
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let value = self.columns[column].value;
        render_cell(value, &self.shown[row], Timestamp::now(), cx)
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        let (entry, value) = (&self.shown[row], self.columns[column].value);
        let text = entry.text(value, Timestamp::now());
        let amounts = entry.load.and_then(|load| amounts(load, value));
        // The color of the bar shows the warning.
        let warning = amounts
            .filter(|_| matches!(value, Value::Cpu | Value::Memory))
            .and_then(|(used, _, limit)| limit_warning(used, limit));
        Some(match warning {
            Some(warning) => format!("{text}, {warning}").into(),
            None => text.into(),
        })
    }

    /// Returns the namespace and the name. The list contains only one type.
    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        #[cfg(test)]
        self.key_reads.update(|count| count + 1);
        Some(self.shown.get(row)?.id.clone().into())
    }
}

/// Shows a color behind a changed row that disappears.
fn flash(time: Instant, color: Hsla) -> impl IntoElement {
    // The start is the identity, so another change starts the animation again.
    let id = format!("change-{time:?}");
    div().absolute().inset_0().with_animation(
        id,
        Animation::new(CHANGE_TIME),
        move |this, progress| this.bg(color.opacity(1. - progress)),
    )
}

fn render_cell(value: Value, entry: &Entry, now: Timestamp, cx: &App) -> Div {
    let quiet = cx.theme().muted_foreground;
    let label = entry.text(value, now);
    let cell = cell(value.is_number());
    match value {
        Value::State => {
            let health = entry.health();
            cell.gap_1p5()
                .when(!label.is_empty(), |this| {
                    this.child(state_shape(health, cx))
                })
                .child(text(label).text_color(health_color(health, cx)))
        }
        Value::Cpu | Value::Memory => {
            let amounts = entry.load.and_then(|load| amounts(load, value));
            cell.gap_2().children(amounts.map(|(used, request, limit)| {
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_right()
                            .text_size(CAPTION)
                            .text_color(quiet)
                            .child(label),
                    )
                    .child(load_bar(used, request, limit, cx).w(px(BAR)))
            }))
        }
        Value::Age | Value::Namespace | Value::Cell(_, true) => {
            cell.text_color(quiet).child(text(label))
        }
        Value::Name | Value::Cell(..) => cell.child(text(label)),
    }
}

/// Returns the used, the reserved, and the highest amount.
fn amounts(load: Load, value: Value) -> Option<(u64, Option<u64>, Option<u64>)> {
    if value == Value::Cpu {
        let used = load.used.cpu_millis?;
        Some((used, load.requests.cpu_millis, load.limits.cpu_millis))
    } else {
        let used = load.used.memory_bytes?;
        Some((used, load.requests.memory_bytes, load.limits.memory_bytes))
    }
}
