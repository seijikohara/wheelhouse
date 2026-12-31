//! The table that the lists with columns use.

use std::iter;

use gpui_kit::{
    App, Div, Edges, Entity, Focusable as _, IntoElement, ParentElement as _, Pixels, SharedString,
    Styled as _, Window,
    component::{
        ActiveTheme as _, FocusableExt as _, Sizable as _, Size, h_flex,
        table::{Column, DataTable, TableDelegate, TableState},
    },
    div, px,
};

const ROW_HEIGHT: Pixels = px(30.);
const HEADER_HEIGHT: Pixels = px(32.);
/// The space at each side of a cell.
const PADDING: Pixels = px(8.);
/// The space at both ends of a row. The text starts below the title of the page.
const EDGE: Pixels = px(16.);
/// The part of the space at both ends that no cell needs.
pub const EDGES: Pixels = px(16.);
/// The narrowest column that takes the remaining space in rem.
pub const NAME_WIDTH: f32 = 8.;

/// Returns the state of a table whose rows the user can select. The widths of the columns
/// follow the content and the window, so the user cannot change them.
pub fn state<D: TableDelegate>(state: TableState<D>) -> TableState<D> {
    state
        .col_movable(false)
        .col_resizable(false)
        .col_selectable(false)
        .loop_selection(false)
}

/// Creates one of `count` columns. A column without a width takes the remaining space.
pub fn column(
    title: impl Into<SharedString>,
    width: Option<Pixels>,
    index: usize,
    count: usize,
    text_size: Pixels,
) -> Column {
    let title = title.into();
    let least = text_size * NAME_WIDTH;
    let side = |is_end| if is_end { EDGE } else { PADDING };
    Column::new(title.clone(), title)
        .paddings(Edges {
            left: side(index == 0),
            right: side(index + 1 == count),
            ..Default::default()
        })
        .width(width.unwrap_or(least))
        .min_width(width.unwrap_or(least))
}

/// Shows a table that fills a page. The frame for the focus of the keyboard is inside of the
/// table, because the areas beside the page would cover the frame of GPUI Kit.
pub fn table<D: TableDelegate>(
    state: &Entity<TableState<D>>,
    label: impl Into<SharedString>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let has_focus = state.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
    let frame = has_focus.then(|| {
        div()
            .absolute()
            .inset_0()
            .border_2()
            .border_color(cx.theme().ring)
    });
    let table = DataTable::new(state)
        .accessibility_label(label)
        .with_size(Size::Size(ROW_HEIGHT))
        .header_row_height(HEADER_HEIGHT)
        .bordered(false)
        .focus_ring(false);
    div().relative().size_full().child(table).children(frame)
}

/// Changes the rows or the columns. The table keeps the selection and the row with an open
/// menu.
pub fn update<D: TableDelegate>(
    state: &Entity<TableState<D>>,
    cx: &mut App,
    change: impl FnOnce(&mut D),
) {
    state.update(cx, |state, cx| {
        // GPUI Kit follows only the selected rows.
        let marked = state.right_clicked_row();
        let marked = marked.and_then(|row| Some((row, state.delegate().row_key(row, cx)?)));
        change(state.delegate_mut());
        state.refresh(cx);
        if let Some((row, key)) = marked {
            let table = state.delegate();
            let count = table.rows_count(cx);
            let row = iter::once(row)
                .filter(|row| *row < count)
                .chain(0..count)
                .find(|row| table.row_key(*row, cx).as_ref() == Some(&key));
            state.set_right_clicked_row(row, cx);
        }
    });
}

/// Returns an empty cell. The content is at the right side of a column with numbers.
pub fn cell(is_number: bool) -> Div {
    let cell = h_flex().size_full().min_w_0();
    if is_number { cell.justify_end() } else { cell }
}

/// Shows text that ends with an ellipsis if the column is narrow.
pub fn text(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}
