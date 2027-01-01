//! The Helm releases of the selected namespaces.

mod details;
mod table;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, StyledExt as _,
        alert::AlertVariant,
        button::Button,
        h_flex,
        resizable::{h_resizable, resizable_panel},
        table::{TableEvent, TableState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use wheelhouse_core::{Control, Error, Namespaces, Release, ReleaseStore, Releases};

use self::{
    details::{ReleaseDetails, ReleaseEvent},
    table::{ReleaseColumn, ReleaseRow, ReleaseTable},
};
use crate::{
    actions::{Confirm, LIST_CONTEXT},
    assets::IconName,
    format,
    model::{ClusterModel, Loaded, release::store_name},
    theme::TITLE,
    ui::{
        data_table,
        elements::{
            alert, caption, empty, empty_actions, explained, measure_width, plain, reading,
            size_beside,
        },
        sidebar,
    },
};

/// The title of the page and the name of its table.
const PAGE_TITLE: &str = "Helm releases";
/// The narrowest list. It has space for the names, the namespaces, and the states.
const LIST_WIDTH: f32 = 400.;
/// The width of new details. They become narrower in a small window.
const DETAILS_WIDTH: f32 = 520.;
/// The limits of the width of the details.
const DETAILS_WIDTHS: (f32, f32) = (340., 760.);

pub struct ReleasesPage {
    model: Entity<ClusterModel>,
    /// The releases of the table. Each number of a row refers to them.
    releases: Loaded<Releases>,
    /// The releases that the next drawing gives to the table.
    received: Option<Loaded<Releases>>,
    table: Entity<TableState<ReleaseTable>>,
    details: Option<(Entity<ReleaseDetails>, Subscription)>,
    /// The focus of the table. The page keeps it while the list has no rows.
    focus: FocusHandle,
    /// The width of the list. It is zero before the first layout.
    width: Pixels,
    _reading: Option<Task<()>>,
    _events: Subscription,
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
        let rows = ReleaseTable::new(window);
        let table = cx.new(|cx| data_table::state(TableState::new(rows, window, cx)));
        let events = cx.subscribe_in(&table, window, |this, _, event, window, cx| {
            if let TableEvent::SelectRow(_) = event {
                this.show_details(window, cx);
            }
        });
        let mut this = Self {
            model,
            releases: Loaded::Reading,
            received: None,
            details: None,
            focus: table.focus_handle(cx),
            table,
            width: px(0.),
            _reading: None,
            _events: events,
        };
        this.read(cx);
        this
    }

    /// Reads the releases again. The present ones stay visible in the meantime.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(api) = model.api() else {
            return;
        };
        let namespaces = model.namespaces().clone();
        let work =
            cx.background_spawn(async move { api.releases(&namespaces, &Control::default()) });
        self._reading = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            // The user can close the page.
            let _ = this.update(cx, |this, cx| this.receive(result, cx));
        }));
    }

    /// Keeps the releases for the next drawing. The table identifies a clicked row by its
    /// number, and a click before the drawing belongs to the rows on the screen.
    pub fn receive(&mut self, result: Result<Releases, Error>, cx: &mut Context<Self>) {
        self.received = Some(match result {
            Ok(mut releases) => {
                releases.releases.sort_by_key(key);
                Loaded::Ready(releases)
            }
            Err(error) => Loaded::Failed(error),
        });
        cx.notify();
    }

    /// Gives the received releases to the table.
    fn show_received(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(releases) = self.received.take() else {
            return;
        };
        self.releases = releases;
        let rows = ReleaseRow::all(self.items());
        data_table::update(&self.table, cx, |table| table.rows = rows);
        if self.details.is_some() {
            // New details ask for another drawing. GPUI ignores the request during a drawing.
            cx.defer_in(window, Self::show_details);
        }
    }

    /// Returns the name of the release in the details.
    #[cfg(test)]
    pub fn shown_release(&self, cx: &App) -> Option<String> {
        let (details, _) = self.details.as_ref()?;
        Some(details.read(cx).release().name.clone())
    }

    fn items(&self) -> &[Release] {
        match &self.releases {
            Loaded::Ready(releases) => &releases.releases,
            _ => &[],
        }
    }

    /// Shows the selected release, or no details after its removal.
    fn show_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let row = self.table.read(cx).selected_row();
        let Some(release) = row.and_then(|row| self.items().get(row)).cloned() else {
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

    /// Selects the columns again after a change of the namespaces, the details, the width, or
    /// the size of the text.
    fn fit_columns(&self, window: &Window, cx: &mut Context<Self>) {
        let text_size = window.rem_size();
        let width = (self.width - data_table::EDGES).max(px(0.)) / text_size;
        let columns =
            ReleaseColumn::fitting(self.has_namespaces(cx), self.details.is_none(), width);
        let table = self.table.read(cx).delegate();
        if table.columns != columns || table.text_size != text_size {
            let table = self.table.clone();
            cx.defer(move |cx| {
                data_table::update(&table, cx, |table| {
                    table.columns = columns;
                    table.text_size = text_size;
                });
            });
        }
    }

    fn render_content(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.releases {
            Loaded::Reading => reading("Reading the Helm releases…", cx).into_any_element(),
            Loaded::Failed(error) => {
                let title = match error {
                    Error::Forbidden(_) => "You cannot read the Helm releases",
                    _ => "Cannot read the Helm releases",
                };
                let reason = plain(error);
                let explanation = format!("Helm stores them in Secrets or in ConfigMaps. {reason}");
                let retry = Button::new("retry-releases")
                    .outline()
                    .label("Try again")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.releases = Loaded::Reading;
                        this.received = None;
                        this.read(cx);
                        cx.notify();
                    }));
                explained(IconName::Ban, title, explanation)
                    .content(empty_actions(retry))
                    .into_any_element()
            }
            Loaded::Ready(Releases { releases, hidden }) if releases.is_empty() => {
                let place = self.model.read(cx).namespace_phrase();
                let (icon, title) = (IconName::Package, format!("No Helm releases in {place}"));
                match hidden {
                    Some((store, error)) => explained(icon, title, hidden_text(*store, error)),
                    None => empty(icon, title),
                }
                .into_any_element()
            }
            Loaded::Ready(Releases { hidden, .. }) => {
                let hidden = hidden.as_ref().map(|(store, error)| {
                    let text = hidden_text(*store, error);
                    let id = "hidden-releases";
                    let note = alert(id, IconName::TriangleAlert, AlertVariant::Warning, text);
                    div().flex_none().px_4().pb_2().child(note)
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
                    .child(div().flex_1().min_h_0().child(data_table::table(
                        &self.table,
                        PAGE_TITLE,
                        window,
                        cx,
                    )))
                    .into_any_element()
            }
        }
    }
}

impl Render for ReleasesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_received(window, cx);
        self.fit_columns(window, cx);
        let count = self.items().len();
        let list = v_flex()
            .key_context(LIST_CONTEXT)
            .when(count == 0, |this| this.track_focus(&self.focus))
            .size_full()
            .bg(cx.theme().background)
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
                            .aria_label(PAGE_TITLE)
                            .text_size(TITLE)
                            .font_semibold()
                            .child(PAGE_TITLE),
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
