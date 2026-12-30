//! The visible rows of a list.

use std::{ops::Range, rc::Rc, time::Instant};

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, Context, Div,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, canvas,
    component::{
        ActiveTheme as _, Icon, Sizable as _, h_flex, menu::ContextMenuExt as _, scroll::Scrollbar,
        tooltip::Tooltip, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rems, uniform_list,
};
use jiff::Timestamp;

use super::{
    CHANGE_TIME, ListPage,
    table::{Entry, ListColumn, Load, Value, fitting},
};
use crate::{
    assets::IconName,
    theme::{BODY, CAPTION, health_color},
    ui::{
        elements::{load_bar, state_shape},
        object_commands,
    },
};

const ROW_HEIGHT: f32 = 30.;
/// The narrowest column with names in rem.
const NAME_WIDTH: f32 = 8.;
/// The width of a bar in pixels.
const BAR: f32 = 36.;
/// The space at both ends of a row in pixels.
const EDGE: f32 = 8.;

/// Gives a cell the width of its column.
fn cell(column: &ListColumn) -> Div {
    let cell = h_flex()
        .min_w_0()
        .px_2()
        .when(column.value.is_number(), |this| this.justify_end());
    match column.width {
        Some(width) => cell.flex_none().w(rems(width)),
        None => cell.flex_1().min_w(rems(NAME_WIDTH)),
    }
}

impl ListPage {
    pub(super) fn render_rows(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let columns = if self.width > px(0.) {
            let width = (self.width - px(2. * EDGE)) / window.rem_size();
            fitting(&self.columns, &self.entries, width)
        } else {
            self.columns.clone()
        };
        let columns: Rc<[ListColumn]> = columns.into();
        let list = cx.entity();
        // The columns depend on the width, which is known only after the layout.
        let measure = canvas(
            move |bounds, _, cx| {
                let width = bounds.size.width;
                if list.read(cx).width != width {
                    cx.defer(move |cx| {
                        list.update(cx, |list, cx| {
                            list.width = width;
                            cx.notify();
                        });
                    });
                }
            },
            |_, (), _, _| {},
        );
        v_flex()
            .relative()
            .size_full()
            .child(measure.absolute().inset_0())
            .child(self.render_header(&columns, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list(
                            "rows",
                            self.shown.len(),
                            cx.processor(move |this, range: Range<usize>, _, cx| {
                                let now = Timestamp::now();
                                range
                                    .map(|index| this.render_row(index, &columns, now, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.scroll),
                    )
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }

    fn render_header(&self, columns: &[ListColumn], cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (hover, color) = (theme.list_hover, theme.muted_foreground);
        h_flex()
            .flex_none()
            .h_8()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .text_size(CAPTION)
            .text_color(color)
            .children(columns.iter().enumerate().map(|(index, column)| {
                let value = column.value;
                let sort = self.sort.filter(|sort| sort.value == value);
                let explanation = column.explanation.clone();
                let icon = sort.map(|sort| {
                    Icon::new(if sort.is_descending {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .xsmall()
                });
                cell(column)
                    .id(("column", index))
                    .test_support()
                    .role(Role::ColumnHeader)
                    .aria_label(column.title.clone())
                    .h_6()
                    .gap_1()
                    .rounded_sm()
                    .hover(|this| this.bg(hover))
                    .child(div().truncate().child(column.title.clone()))
                    .children(icon)
                    .when(!explanation.is_empty(), |this| {
                        this.tooltip(move |window, cx| {
                            Tooltip::new(explanation.clone()).build(window, cx)
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.change_sort(value, cx)))
            }))
    }

    fn render_row(
        &self,
        index: usize,
        columns: &[ListColumn],
        now: Timestamp,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = &self.shown[index];
        let key = entry.row.key.clone();
        let is_selected = self.selection.contains(&key);
        let theme = cx.theme();
        let (hover, active, flash) = (theme.list_hover, theme.list_active, theme.accent);
        let changed_at = self
            .changed_at
            .get(&key)
            .filter(|time| time.elapsed() < CHANGE_TIME && !cx.reduce_motion())
            .copied();
        let (clicked, pressed) = (key.clone(), key.clone());
        let row = h_flex()
            .id(("row", index))
            .test_support()
            .role(Role::Row)
            .aria_label(key.name.clone())
            .aria_selected(is_selected)
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_2()
            .text_size(BODY)
            .cursor_default()
            .when(entry.row.is_deleting, |this| this.opacity(0.6))
            .map(|this| {
                if is_selected {
                    this.bg(active)
                } else {
                    this.hover(|this| this.bg(hover))
                }
            })
            .children(
                columns
                    .iter()
                    .map(|column| render_cell(column, entry, now, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.selection.select_for_menu(pressed.clone());
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click(&clicked, event, window, cx);
            }))
            .context_menu({
                let page = cx.weak_entity();
                move |menu, _, cx| {
                    let Some(page) = page.upgrade() else {
                        return menu;
                    };
                    let page = page.read(cx);
                    let (model, objects) = (page.model.clone(), page.selected());
                    object_commands::menu(menu, &model, &objects, cx)
                }
            });
        match changed_at {
            Some(time) => flashing(row.into_any_element(), time, flash).into_any_element(),
            None => row.into_any_element(),
        }
    }

    fn click(
        &mut self,
        key: &wheelhouse_core::ObjectKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let order = super::table::keys(&self.shown);
        self.selection.click(key.clone(), event.modifiers(), &order);
        if event.click_count() > 1 {
            self.open(cx);
        }
        self.announce(cx);
    }
}

/// Shows a color behind a changed row that disappears.
fn flashing(row: AnyElement, time: Instant, color: gpui_kit::Hsla) -> impl IntoElement {
    // The start is the identity, so another change starts the animation again.
    let id = format!("change-{time:?}");
    div().w_full().child(row).with_animation(
        id,
        Animation::new(CHANGE_TIME),
        move |this, progress| this.bg(color.opacity(1. - progress)),
    )
}

fn render_cell(column: &ListColumn, entry: &Entry, now: Timestamp, cx: &App) -> Div {
    let quiet = cx.theme().muted_foreground;
    let text = entry.text(column.value, now);
    match column.value {
        Value::Name => cell(column).child(div().truncate().child(text)),
        Value::State => {
            let health = entry.health();
            cell(column)
                .gap_1p5()
                .when(!text.is_empty(), |this| this.child(state_shape(health, cx)))
                .child(
                    div()
                        .truncate()
                        .text_color(health_color(health, cx))
                        .child(text),
                )
        }
        Value::Cpu | Value::Memory => {
            let amounts = entry.load.and_then(|load| amounts(load, column.value));
            cell(column)
                .gap_2()
                .children(amounts.map(|(used, request, limit)| {
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_right()
                                .text_size(CAPTION)
                                .text_color(quiet)
                                .child(text),
                        )
                        .child(load_bar(used, request, limit, cx).w(px(BAR)))
                }))
        }
        Value::Age | Value::Cell(_, true) => cell(column).text_color(quiet).child(text),
        Value::Namespace => cell(column)
            .text_color(quiet)
            .child(div().truncate().child(text)),
        Value::Cell(..) => cell(column).child(div().truncate().child(text)),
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
