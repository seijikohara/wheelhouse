//! The rows and the columns of the Helm releases.

use std::collections::HashMap;

use gpui_kit::{
    App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, Stateful, Styled as _, TestSupportExt as _, Window,
    base::SelectionKey,
    component::{
        ActiveTheme as _,
        table::{Column, TableDelegate, TableState},
    },
    div,
};
use jiff::Timestamp;
use wheelhouse_core::Release;

use crate::{
    format,
    model::release::{health, state, store_name},
    theme::{BODY, CAPTION},
    ui::{
        data_table::{self, cell, text},
        elements::{button_caption, state_shape},
        pages::list::fit,
    },
};

/// A column of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReleaseColumn {
    Name,
    Namespace,
    Chart,
    AppVersion,
    State,
    Revision,
    Updated,
}

impl ReleaseColumn {
    /// Returns the columns that fit into a width in rem. The width is zero before the first
    /// layout.
    pub fn fitting(has_namespaces: bool, is_wide: bool, width: f32) -> Vec<Self> {
        let mut columns = vec![Self::Name];
        if has_namespaces {
            columns.push(Self::Namespace);
        }
        columns.push(Self::Chart);
        if is_wide {
            columns.push(Self::AppVersion);
        }
        columns.extend([Self::State, Self::Revision, Self::Updated]);
        if width > 0. {
            fit(
                &mut columns,
                width,
                |column| column.width().unwrap_or(data_table::NAME_WIDTH),
                |column| column.importance(),
            );
        }
        columns
    }

    fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Namespace => "Namespace",
            Self::Chart => "Chart",
            Self::AppVersion => "App version",
            Self::State => "State",
            Self::Revision => "Revision",
            Self::Updated => "Updated",
        }
    }

    /// Returns the width in rem. The names use the remaining space.
    fn width(self) -> Option<f32> {
        match self {
            Self::Name => None,
            Self::Namespace | Self::State => Some(8.),
            Self::Chart => Some(11.),
            Self::AppVersion => Some(7.),
            Self::Revision | Self::Updated => Some(5.),
        }
    }

    /// Returns the importance in a narrow list. The names always stay.
    fn importance(self) -> Option<u8> {
        match self {
            Self::AppVersion => Some(0),
            Self::Revision => Some(1),
            Self::Chart => Some(2),
            Self::Updated => Some(3),
            Self::Namespace => Some(4),
            Self::State => Some(5),
            Self::Name => None,
        }
    }

    fn is_number(self) -> bool {
        matches!(self, Self::Revision | Self::Updated)
    }
}

/// A release in the list.
pub(super) struct ReleaseRow {
    release: Release,
    /// The namespace, the name, and the store. Both stores can contain the same name.
    id: SharedString,
    /// The store that distinguishes the release from another one with the same name.
    store: Option<&'static str>,
}

impl ReleaseRow {
    pub fn all(releases: &[Release]) -> Vec<Self> {
        let place = |release: &Release| (release.namespace.clone(), release.name.clone());
        let mut counts = HashMap::new();
        for release in releases {
            *counts.entry(place(release)).or_insert(0) += 1;
        }
        let rows = releases.iter().map(|release| {
            let (namespace, name) = (&release.namespace, &release.name);
            let store = store_name(release.store);
            Self {
                release: release.clone(),
                id: format!("{namespace}/{name}/{store}").into(),
                store: (counts[&place(release)] > 1).then_some(store),
            }
        });
        rows.collect()
    }

    fn text(&self, column: ReleaseColumn, now: Timestamp) -> String {
        let release = &self.release;
        match column {
            ReleaseColumn::Name => release.name.clone(),
            ReleaseColumn::Namespace => release.namespace.clone(),
            ReleaseColumn::Chart => format!("{} {}", release.chart, release.chart_version),
            ReleaseColumn::AppVersion => release.app_version.clone().unwrap_or_default(),
            ReleaseColumn::State => state(release).to_string(),
            ReleaseColumn::Revision => release.revision.to_string(),
            ReleaseColumn::Updated => format::age(release.updated_at, now),
        }
    }
}

/// The content of the table.
pub(super) struct ReleaseTable {
    pub rows: Vec<ReleaseRow>,
    pub columns: Vec<ReleaseColumn>,
    /// The size of the text, which decides the widths of the columns.
    pub text_size: Pixels,
}

impl ReleaseTable {
    pub fn new(window: &Window) -> Self {
        Self {
            rows: Vec::new(),
            columns: Vec::new(),
            text_size: window.rem_size(),
        }
    }
}

impl TableDelegate for ReleaseTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        let column = self.columns[index];
        let width = column.width().map(|width| self.text_size * width);
        let count = self.columns.len();
        data_table::column(column.title(), width, index, count, self.text_size)
    }

    fn fill_column(&self, index: usize, _: &App) -> bool {
        self.columns[index].width().is_none()
    }

    fn render_th(
        &mut self,
        index: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = self.columns[index];
        cell(column.is_number())
            .id(("release-column", index))
            .test_support()
            .text_size(CAPTION)
            .child(text(column.title()))
    }

    fn render_tr(
        &mut self,
        index: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div().id(("release", index)).text_size(BODY)
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (row, column) = (&self.rows[row], self.columns[column]);
        let label = text(row.text(column, Timestamp::now()));
        let cell = cell(column.is_number());
        match column {
            ReleaseColumn::Name => cell
                .gap_2()
                .child(label)
                .children(row.store.map(|store| button_caption(store, cx).flex_none())),
            ReleaseColumn::State => cell
                .gap_1p5()
                .child(state_shape(health(&row.release), cx))
                .child(label),
            ReleaseColumn::Namespace | ReleaseColumn::Updated => {
                cell.text_color(cx.theme().muted_foreground).child(label)
            }
            _ => cell.child(label),
        }
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        let (row, column) = (&self.rows[row], self.columns[column]);
        let label = row.text(column, Timestamp::now());
        let store = row.store.filter(|_| column == ReleaseColumn::Name);
        Some(match store {
            Some(store) => format!("{label}, {store}").into(),
            None => label.into(),
        })
    }

    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        Some(self.rows.get(row)?.id.clone().into())
    }
}
