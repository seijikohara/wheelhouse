//! The Helm releases of the selected namespaces.

mod details;

use std::collections::HashMap;

use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, StyledExt as _,
        button::Button,
        h_flex,
        resizable::{h_resizable, resizable_panel},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rems,
};
use jiff::Timestamp;
use wheelhouse_core::{Control, Error, Namespaces, Release, ReleaseStore, Releases};

use self::details::{ReleaseDetails, ReleaseEvent};
use super::list::fit;
use crate::{
    actions::{Confirm, LIST_CONTEXT, SelectFirst, SelectLast, SelectNext, SelectPrevious},
    assets::IconName,
    format,
    model::{
        ClusterModel, Loaded,
        release::{health, state, store_name},
    },
    theme::{BODY, CAPTION, TITLE, lamp},
    ui::{
        elements::{
            Placeholder, banner, caption, measure_width, plain, reading, scroll_area, size_beside,
            state_shape,
        },
        sidebar,
    },
};

const ROW_HEIGHT: f32 = 30.;
/// The narrowest list. It has space for the names, the namespaces, and the states.
const LIST_WIDTH: f32 = 400.;
/// The width of new details. They become narrower in a small window.
const DETAILS_WIDTH: f32 = 520.;
/// The limits of the width of the details.
const DETAILS_WIDTHS: (f32, f32) = (340., 760.);

/// The space at both ends of a row in pixels.
const EDGE: f32 = 8.;
/// The narrowest column with names in rem.
const NAME_WIDTH: f32 = 8.;

/// A column of the list.
#[derive(Clone, Copy)]
enum Column {
    Name,
    Namespace,
    Chart,
    AppVersion,
    State,
    Revision,
    Updated,
}

impl Column {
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

    /// Returns an empty cell with the width of the column.
    fn cell(self) -> Div {
        let cell = h_flex()
            .min_w_0()
            .px_2()
            .when(matches!(self, Self::Revision | Self::Updated), |this| {
                this.justify_end()
            });
        match self.width() {
            Some(width) => cell.flex_none().w(rems(width)),
            None => cell.flex_1().min_w(rems(NAME_WIDTH)),
        }
    }
}

pub struct ReleasesPage {
    model: Entity<ClusterModel>,
    releases: Loaded<Releases>,
    selected: Option<Key>,
    details: Option<(Entity<ReleaseDetails>, Subscription)>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The width of the list. It is zero before the first layout.
    width: Pixels,
    _reading: Option<Task<()>>,
}

impl Focusable for ReleasesPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The namespace, the name, and the store. Both stores can contain the same name.
type Key = (String, String, ReleaseStore);

fn key(release: &Release) -> Key {
    let (namespace, name) = (release.namespace.clone(), release.name.clone());
    (namespace, name, release.store)
}

/// Explains why the releases of a store are not in the list.
fn hidden_text(store: ReleaseStore, error: &Error) -> String {
    let store = store_name(store);
    format!("You cannot read the releases in {store}. {}", plain(error))
}

impl ReleasesPage {
    pub fn new(model: Entity<ClusterModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            model,
            releases: Loaded::Reading,
            selected: None,
            details: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            width: px(0.),
            _reading: None,
        };
        this.read(window, cx);
        this
    }

    /// Reads the releases again. The present ones stay visible in the meantime.
    pub fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(api) = model.api() else {
            return;
        };
        let namespaces = model.namespaces().clone();
        let work =
            cx.background_spawn(async move { api.releases(&namespaces, &Control::default()) });
        self._reading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // The user can close the page.
            let _ = this.update_in(cx, |this, window, cx| {
                this.releases = match result {
                    Ok(mut releases) => {
                        releases.releases.sort_by_key(key);
                        Loaded::Ready(releases)
                    }
                    Err(error) => Loaded::Failed(error),
                };
                if this.details.is_some() {
                    this.show_details(window, cx);
                }
                cx.notify();
            });
        }));
    }

    fn items(&self) -> &[Release] {
        match &self.releases {
            Loaded::Ready(releases) => &releases.releases,
            _ => &[],
        }
    }

    fn position(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.items()
            .iter()
            .position(|release| key(release) == *selected)
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(release) = self.items().get(index) else {
            return;
        };
        self.selected = Some(key(release));
        self.scroll.scroll_to_item(index);
        self.show_details(window, cx);
    }

    fn step(&mut self, distance: isize, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.items().len().saturating_sub(1);
        let index = match self.position() {
            Some(position) => position.saturating_add_signed(distance).min(last),
            None if distance < 0 => last,
            None => 0,
        };
        self.select(index, window, cx);
    }

    /// Shows the selected release, or no details after its removal.
    fn show_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let release = self.position().map(|position| &self.items()[position]);
        let Some(release) = release.cloned() else {
            self.details = None;
            return;
        };
        if let Some((details, _)) = &self.details
            && *details.read(cx).release() == release
        {
            return;
        }
        // The same part stays visible for another release.
        let tab = self
            .details
            .as_ref()
            .map(|(details, _)| details.read(cx).tab());
        let model = self.model.clone();
        let details =
            cx.new(|cx| ReleaseDetails::new(model, release, tab.unwrap_or_default(), window, cx));
        let events = cx.subscribe_in(
            &details,
            window,
            |this, _, event: &ReleaseEvent, window, cx| match event {
                ReleaseEvent::Close => {
                    this.close_details(window, cx);
                }
            },
        );
        self.details = Some((details, events));
    }

    /// Closes the details. Returns `false` if they are not open.
    pub fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_open = self.details.take().is_some();
        if is_open {
            self.focus.focus(window, cx);
            cx.notify();
        }
        is_open
    }

    pub fn toggle_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.close_details(window, cx) {
            self.show_details(window, cx);
        }
    }

    /// Returns whether the list needs the column with the namespaces.
    fn has_namespaces(&self, cx: &App) -> bool {
        match self.model.read(cx).namespaces() {
            Namespaces::All => true,
            Namespaces::Some(names) => names.len() > 1,
        }
    }

    /// Returns the columns that fit into the list.
    fn columns(&self, window: &Window, cx: &App) -> Vec<Column> {
        let mut columns = vec![Column::Name];
        if self.has_namespaces(cx) {
            columns.push(Column::Namespace);
        }
        columns.push(Column::Chart);
        if self.details.is_none() {
            columns.push(Column::AppVersion);
        }
        columns.extend([Column::State, Column::Revision, Column::Updated]);
        if self.width > px(0.) {
            let width = (self.width - px(2. * EDGE)) / window.rem_size();
            fit(
                &mut columns,
                width,
                |column| column.width().unwrap_or(NAME_WIDTH),
                |column| column.importance(),
            );
        }
        columns
    }

    fn render_header(columns: &[Column], cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .h_8()
            .px(px(EDGE))
            .border_b_1()
            .border_color(theme.border)
            .text_size(CAPTION)
            .text_color(theme.muted_foreground)
            .children(columns.iter().enumerate().map(|(index, column)| {
                column
                    .cell()
                    .id(("release-column", index))
                    .test_support()
                    .role(Role::ColumnHeader)
                    .aria_label(column.title())
                    .child(div().truncate().child(column.title()))
            }))
    }

    /// Shows a release. `store` is the one that distinguishes it from another release with
    /// the same name.
    fn render_row(
        &self,
        index: usize,
        release: &Release,
        columns: &[Column],
        store: Option<&'static str>,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_selected = self.selected.as_ref() == Some(&key(release));
        let theme = cx.theme();
        let (hover, active, quiet) = (theme.list_hover, theme.list_active, theme.muted_foreground);
        let text = |text: String| div().truncate().child(text);
        h_flex()
            .id(("release", index))
            .test_support()
            .role(Role::Row)
            .aria_label(match store {
                Some(store) => format!("{}, {store}", release.name),
                None => release.name.clone(),
            })
            .aria_selected(is_selected)
            .flex_none()
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(EDGE))
            .text_size(BODY)
            .cursor_default()
            .map(|this| {
                if is_selected {
                    this.bg(active)
                } else {
                    this.hover(|this| this.bg(hover))
                }
            })
            .children(columns.iter().map(|column| {
                let cell = column.cell();
                match column {
                    Column::Name => cell
                        .gap_2()
                        .child(text(release.name.clone()))
                        .children(store.map(|store| caption(store, cx).flex_none())),
                    Column::Namespace => cell
                        .text_color(quiet)
                        .child(text(release.namespace.clone())),
                    Column::Chart => {
                        cell.child(text(format!("{} {}", release.chart, release.chart_version)))
                    }
                    Column::AppVersion => {
                        cell.child(text(release.app_version.clone().unwrap_or_default()))
                    }
                    Column::State => cell
                        .gap_1p5()
                        .child(state_shape(health(release), cx))
                        .child(text(state(release))),
                    Column::Revision => cell.child(release.revision.to_string()),
                    Column::Updated => cell
                        .text_color(quiet)
                        .child(format::age(release.updated_at, now)),
                }
            }))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                this.select(index, window, cx);
            }))
    }

    fn render_content(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.releases {
            Loaded::Reading => reading("Reading the Helm releases…", cx).into_any_element(),
            Loaded::Failed(error) => {
                let title = match error {
                    Error::Forbidden(_) => "You cannot read the Helm releases",
                    _ => "Cannot read the Helm releases",
                };
                Placeholder::new(IconName::Ban, title)
                    .explanation(format!(
                        "Helm stores them in Secrets or in ConfigMaps. {}",
                        plain(error)
                    ))
                    .action(
                        Button::new("retry-releases")
                            .outline()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.releases = Loaded::Reading;
                                this.read(window, cx);
                                cx.notify();
                            })),
                    )
                    .render(cx)
                    .into_any_element()
            }
            Loaded::Ready(Releases { releases, hidden }) if releases.is_empty() => {
                let place = self.model.read(cx).namespace_phrase();
                let mut empty =
                    Placeholder::new(IconName::Package, format!("No Helm releases in {place}"));
                if let Some((store, error)) = hidden {
                    empty = empty.explanation(hidden_text(*store, error));
                }
                empty.render(cx).into_any_element()
            }
            Loaded::Ready(Releases { releases, hidden }) => {
                let now = Timestamp::now();
                let columns = self.columns(window, cx);
                let place = |release: &Release| (release.namespace.clone(), release.name.clone());
                let mut counts = HashMap::new();
                for release in releases {
                    *counts.entry(place(release)).or_insert(0) += 1;
                }
                let rows: Vec<_> = releases
                    .iter()
                    .enumerate()
                    .map(|(index, release)| {
                        let is_twin = counts[&place(release)] > 1;
                        let store = is_twin.then(|| store_name(release.store));
                        self.render_row(index, release, &columns, store, now, cx)
                    })
                    .collect();
                let hidden = hidden.as_ref().map(|(store, error)| {
                    let text = hidden_text(*store, error);
                    div()
                        .id("hidden-releases")
                        .test_support()
                        .role(Role::Note)
                        .aria_label(text.clone())
                        .flex_none()
                        .px_4()
                        .pb_2()
                        .child(banner(IconName::TriangleAlert, lamp(cx), text, cx))
                });
                let measure = measure_width(
                    cx.entity(),
                    |page| page.width,
                    |page, width| page.width = width,
                );
                v_flex()
                    .relative()
                    .size_full()
                    .child(measure)
                    .children(hidden)
                    .child(Self::render_header(&columns, cx))
                    .child(div().flex_1().min_h_0().child(scroll_area(
                        "releases-list",
                        &self.scroll,
                        |area| area.flex().flex_col().children(rows),
                    )))
                    .into_any_element()
            }
        }
    }
}

impl Render for ReleasesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.items().len();
        let list = v_flex()
            .key_context(LIST_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                this.step(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, window, cx| this.select(0, window, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, window, cx| {
                this.select(this.items().len().saturating_sub(1), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.show_details(window, cx)))
            .child(
                h_flex()
                    .flex_none()
                    .h_12()
                    .gap_2()
                    .px_4()
                    .child(
                        div()
                            .id("releases-title")
                            .role(Role::Heading)
                            .text_size(TITLE)
                            .font_semibold()
                            .child("Helm releases"),
                    )
                    .when(count > 0, |this| {
                        this.child(caption(format::digits(count), cx))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_content(window, cx)),
            );
        let space = window.viewport_size().width - sidebar::WIDTH;
        h_resizable("release-columns")
            .child(
                resizable_panel()
                    .size_range(px(LIST_WIDTH)..Pixels::MAX)
                    .child(list),
            )
            .children(self.details.as_ref().map(|(details, _)| {
                resizable_panel()
                    .size(px(DETAILS_WIDTH))
                    .size_range(size_beside(DETAILS_WIDTHS, LIST_WIDTH, space))
                    .flex_none()
                    .child(details.clone())
            }))
    }
}
