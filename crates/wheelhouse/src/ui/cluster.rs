//! The content of the window for one open context.

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        alert::AlertVariant,
        button::{Button, ButtonVariants as _},
        h_flex,
        resizable::{h_resizable, resizable_panel, v_resizable},
        v_flex,
    },
    div, px, size, text,
};
use wheelhouse_core::{Context as ClusterContext, Error, ObjectRef};

use super::{
    Shell,
    details::{DetailsEvent, DetailsPanel},
    dialogs::{self, leave},
    dock::{Dock, Hidden},
    elements::{
        NO_VERIFICATION, alert, commands, empty_actions, explained, plain, reading, size_beside,
    },
    log_view::LogView,
    pages::{
        attention::AttentionPage,
        comparison::ComparisonPage,
        list::{ListEvent, ListPage},
        releases::ReleasesPage,
    },
    sidebar::{self, Place, Sidebar},
};
#[cfg(test)]
use crate::model::comparison::Comparison;
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterEvent, ClusterModel, Connection, Destination, DetailTab, KindId, forwards::Forwards,
        kinds::ports,
    },
    theme,
};

/// The smallest width of the page beside the details.
const PAGE_WIDTH: f32 = 360.;
const DETAILS_WIDTH: f32 = 460.;
const PAGE_HEIGHT: f32 = 200.;
const DOCK_HEIGHT: f32 = 320.;
/// The limits of the height of the area at the bottom.
const DOCK_HEIGHTS: (f32, f32) = (140., 640.);
/// The limits of the width of the details.
const DETAILS_WIDTHS: (f32, f32) = (340., 760.);

pub struct ClusterView {
    model: Entity<ClusterModel>,
    sidebar: Entity<Sidebar>,
    place: Place,
    page: Page,
    details: Option<Entity<DetailsPanel>>,
    /// The object for a new page with a comparison.
    compared: Option<ObjectRef>,
    /// Whether a selected object shows its details.
    has_details: bool,
    dock: Entity<Dock>,
    has_dock: bool,
    /// The number of the forwarded ports in the list.
    port_count: usize,
    shell: WeakEntity<Shell>,
    focus: FocusHandle,
    _page_events: Option<Subscription>,
    _details_events: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// The content in the middle of the window.
enum Page {
    /// The page has no content yet.
    Empty,
    Attention(Entity<AttentionPage>),
    List(Entity<ListPage>),
    Releases(Entity<ReleasesPage>),
    Comparison(Entity<ComparisonPage>),
}

impl Focusable for ClusterView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ClusterView {
    pub fn new(
        model: Entity<ClusterModel>,
        shell: WeakEntity<Shell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dock = cx.new(|cx| Dock::new(model.clone(), cx));
        let forwards = dock.read(cx).forwards().clone();
        let subscriptions = vec![
            cx.subscribe_in(&dock, window, |this, _, _: &Hidden, window, cx| {
                this.has_dock = false;
                this.focus_page(window, cx);
                cx.notify();
            }),
            cx.observe_in(&forwards, window, Self::show_new_port),
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe_in(&model, window, Self::handle),
        ];
        Self {
            sidebar: cx.new(|cx| Sidebar::new(model.clone(), cx)),
            model,
            place: Place::default(),
            page: Page::Empty,
            details: None,
            compared: None,
            has_details: true,
            port_count: forwards.read(cx).items().len(),
            dock,
            has_dock: false,
            shell,
            _page_events: None,
            _details_events: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows the list of the ports after the user added one.
    fn show_new_port(
        &mut self,
        forwards: Entity<Forwards>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = forwards.read(cx).items().len();
        if count > self.port_count {
            self.dock.update(cx, Dock::show_ports);
            self.open_dock(window, cx);
        }
        self.port_count = count;
    }

    pub fn model(&self) -> &Entity<ClusterModel> {
        &self.model
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    fn handle(
        &mut self,
        _: &Entity<ClusterModel>,
        event: &ClusterEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ClusterEvent::Show(destination) => self.show(destination.clone(), window, cx),
            ClusterEvent::ReleasesChanged => {
                if let Page::Releases(page) = &self.page {
                    page.update(cx, |page, cx| page.read(cx));
                }
            }
            // The window opens the dialog.
            ClusterEvent::CreateAgain(_) | ClusterEvent::UpgradeRelease(_) => {}
            // The comparison reports the servers of other contexts, too.
            ClusterEvent::ServerChanged if self.model.read(cx).api().is_some() => {}
            ClusterEvent::ServerChanged => {
                // The page would follow the earlier server.
                self.page = Page::Empty;
                self._page_events = None;
                if !self.has_changes(cx) {
                    self.details = None;
                }
                cx.notify();
            }
            ClusterEvent::Restarted => {
                self.open_place(window, cx);
                if self.has_changes(cx) {
                    // New details would not contain the text of the user.
                    if let Some(details) = &self.details {
                        details.update(cx, |details, cx| details.watch(window, cx));
                    }
                } else if let Some(details) = self.details.take() {
                    let (object, tab) = {
                        let details = details.read(cx);
                        (details.object().clone(), details.tab())
                    };
                    self.show_details(object, tab, window, cx);
                }
            }
        }
    }

    /// Returns whether the details contain YAML that the user changed and did not apply.
    pub fn has_changes(&self, cx: &App) -> bool {
        self.details
            .as_ref()
            .is_some_and(|details| details.read(cx).has_changes(cx))
    }

    /// Describes the work that ends with the app. A change by Helm that must not stop is not
    /// a part of it, because the app waits for the change.
    pub fn unfinished_work(&self, cx: &App) -> Vec<String> {
        let model = self.model.read(cx);
        let name = &model.context().name;
        let shells = self.dock.read(cx).open_shells(cx);
        let changes = model.running_changes();
        let changes = changes.filter_map(|change| match &change.helm {
            None => Some(format!(
                "A change of {name} is still running. The cluster can keep only a part of it."
            )),
            Some(helm) => helm.stores_state().then(|| {
                let (activity, release) = (helm.activity(), &helm.release);
                format!(
                    "Helm still {activity} the release {release} of {name}. Wheelhouse stops \
                     Helm, and quits after its end. {}",
                    helm.result_of_stop()
                )
            }),
        });
        let yaml = self.has_changes(cx).then(|| leave::lost_yaml(name));
        let shells = (shells > 0).then(|| {
            let shells = format::count(shells, "open shell");
            format!("Wheelhouse ends {shells} of {name}.")
        });
        changes.chain(yaml).chain(shells).collect()
    }

    /// Asks whether the app can discard the changed YAML, and then calls `on_leave`.
    fn ask_to_discard(
        &self,
        on_leave: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (leaving, staying) = (cx.weak_entity(), cx.weak_entity());
        leave::Question::yaml()
            .on_stay(move |_, cx| {
                // The tab can be closed.
                let _ = staying.update(cx, |this, cx| this.select_details(cx));
            })
            .ask(
                move |window, cx| {
                    let _ = leaving.update(cx, |this, cx| {
                        if let Some(details) = &this.details {
                            details.update(cx, |details, cx| details.discard_changes(window, cx));
                        }
                        on_leave(this, window, cx);
                    });
                },
                window,
                cx,
            );
    }

    /// Selects the row of the object in the details.
    fn select_details(&self, cx: &mut Context<Self>) {
        let (Some(details), Page::List(list)) = (&self.details, &self.page) else {
            return;
        };
        let object = details.read(cx).object().clone();
        if self.place == Place::Kind(object.resource.clone()) {
            list.update(cx, |list, cx| list.select(&object.key, cx));
        }
    }

    /// Returns whether the details of an object replace YAML that the user changed.
    fn replaces_changes(&self, object: &ObjectRef, cx: &App) -> bool {
        let details = self.details.as_ref();
        details.is_some_and(|details| details.read(cx).object() != object) && self.has_changes(cx)
    }

    /// Returns whether a destination removes YAML that the user changed.
    fn discards_changes(&self, destination: &Destination, cx: &App) -> bool {
        let place = match destination {
            Destination::Object(object, _) | Destination::CrashLog(object, _) => {
                return self.replaces_changes(object, cx);
            }
            Destination::Port(_) => return false,
            Destination::Attention => Place::Attention,
            Destination::Kind(resource) => Place::Kind(resource.clone()),
            Destination::Releases => Place::Releases,
            Destination::Comparison(_) => Place::Comparison,
        };
        place != self.place && self.has_changes(cx)
    }

    /// Shows a place of the cluster. Asks first if the user would lose changed YAML.
    pub fn show(&mut self, destination: Destination, window: &mut Window, cx: &mut Context<Self>) {
        let keeps_focus = self
            .sidebar
            .update(cx, |sidebar, _| sidebar.take_keeps_focus());
        if self.discards_changes(&destination, cx) {
            self.ask_to_discard(
                move |this, window, cx| this.show(destination.clone(), window, cx),
                window,
                cx,
            );
            return;
        }
        let place = match destination {
            Destination::Attention => Place::Attention,
            Destination::Kind(resource) => Place::Kind(resource),
            Destination::Releases => Place::Releases,
            Destination::Comparison(object) => {
                match &self.page {
                    Page::Comparison(page) => {
                        page.update(cx, |page, cx| page.set_object(object, window, cx));
                    }
                    _ => self.compared = object,
                }
                Place::Comparison
            }
            Destination::Object(object, tab) => {
                if let Page::List(list) = &self.page
                    && self.place == Place::Kind(object.resource.clone())
                {
                    list.update(cx, |list, cx| list.select(&object.key, cx));
                }
                self.has_details = true;
                self.show_details(object, tab, window, cx);
                return;
            }
            Destination::CrashLog(object, container) => {
                self.has_details = true;
                self.show_details(object, DetailTab::Overview, window, cx);
                if let Some(details) = &self.details {
                    details.update(cx, |details, cx| details.show_crash(&container, window, cx));
                }
                return;
            }
            Destination::Port(object) => {
                self.ask_port(object, window, cx);
                return;
            }
        };
        if place != self.place {
            self.place = place.clone();
            self.details = None;
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.set_place(place, cx));
            self.open_place(window, cx);
        }
        if !keeps_focus {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// Creates the page of the present place.
    fn open_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._page_events = None;
        self.page = match &self.place {
            Place::Kind(resource) => {
                let (model, resource) = (self.model.clone(), resource.clone());
                let list = cx.new(|cx| ListPage::new(model, resource, window, cx));
                self._page_events = Some(cx.subscribe_in(&list, window, Self::handle_list));
                Page::List(list)
            }
            Place::Attention => {
                let model = self.model.clone();
                Page::Attention(cx.new(|cx| AttentionPage::new(model, cx)))
            }
            Place::Comparison => {
                let (model, object) = (self.model.clone(), self.compared.take());
                Page::Comparison(cx.new(|cx| ComparisonPage::new(model, object, window, cx)))
            }
            Place::Releases => {
                let model = self.model.clone();
                Page::Releases(cx.new(|cx| ReleasesPage::new(model, window, cx)))
            }
        };
        cx.notify();
    }

    fn handle_list(
        &mut self,
        _: &Entity<ListPage>,
        event: &ListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let object = match event {
            ListEvent::Selected(object) if self.has_details => object,
            ListEvent::Selected(_) => return,
            ListEvent::Opened(object) => {
                self.has_details = true;
                object
            }
        };
        let object = object.clone();
        let tab = self.details.as_ref().map(|details| details.read(cx).tab());
        let tab = tab.unwrap_or_default();
        if self.replaces_changes(&object, cx) {
            self.ask_to_discard(
                move |this, window, cx| this.show_details(object.clone(), tab, window, cx),
                window,
                cx,
            );
            return;
        }
        self.show_details(object, tab, window, cx);
    }

    fn show_details(
        &mut self,
        object: ObjectRef,
        tab: DetailTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(details) = &self.details
            && *details.read(cx).object() == object
        {
            details.update(cx, |details, cx| details.select_tab(tab, window, cx));
            return;
        }
        let model = self.model.clone();
        let details = cx.new(|cx| DetailsPanel::new(model, object, tab, window, cx));
        self._details_events =
            Some(
                cx.subscribe_in(&details, window, |this, _, event, window, cx| match event {
                    DetailsEvent::Close => this.toggle_details(window, cx),
                    DetailsEvent::KeepLog(log) => {
                        this.dock
                            .update(cx, |dock, cx| dock.keep_log(log.clone(), cx));
                        this.open_dock(window, cx);
                    }
                    DetailsEvent::OpenShell(request) => {
                        this.dock.update(cx, |dock, cx| {
                            dock.open_shell(request.clone(), window, cx);
                        });
                        this.open_dock(window, cx);
                    }
                }),
            );
        self.details = Some(details);
        cx.notify();
    }

    pub fn details(&self) -> Option<&Entity<DetailsPanel>> {
        self.details.as_ref()
    }

    pub fn list(&self) -> Option<&Entity<ListPage>> {
        match &self.page {
            Page::List(list) => Some(list),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn releases(&self) -> Option<&Entity<ReleasesPage>> {
        match &self.page {
            Page::Releases(page) => Some(page),
            _ => None,
        }
    }

    pub fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).api().is_none() {
            // The page is not on the screen, so no key would reach the window.
            self.focus.focus(window, cx);
            return;
        }
        match &self.page {
            Page::List(list) => list.focus_handle(cx).focus(window, cx),
            Page::Attention(page) => page.focus_handle(cx).focus(window, cx),
            Page::Comparison(page) => page.focus_handle(cx).focus(window, cx),
            Page::Releases(page) => page.focus_handle(cx).focus(window, cx),
            Page::Empty => self.focus.focus(window, cx),
        }
    }

    /// Hides the details, or shows those of the selected object.
    pub fn toggle_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Page::Releases(page) = &self.page {
            page.update(cx, |page, cx| page.toggle_details(window, cx));
            return;
        }
        if self.has_changes(cx) {
            self.ask_to_discard(Self::toggle_details, window, cx);
            return;
        }
        self.has_details = self.details.is_none();
        if self.has_details {
            let selected = self.list().map(|list| list.read(cx).selected(cx));
            if let Some(object) = selected.unwrap_or_default().first() {
                self.show_details(object.clone(), DetailTab::default(), window, cx);
            }
        } else {
            self.details = None;
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// Shows or hides the logs, the shells, and the ports.
    pub fn toggle_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_dock {
            self.has_dock = false;
            self.focus_page(window, cx);
            cx.notify();
            return;
        }
        if self.dock.read(cx).is_empty() {
            self.dock.update(cx, Dock::show_ports);
        }
        self.open_dock(window, cx);
    }

    fn open_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.has_dock = true;
        self.dock.update(cx, |dock, cx| dock.focus(window, cx));
        cx.notify();
    }

    /// Asks for a port of an object.
    fn ask_port(&mut self, object: ObjectRef, window: &mut Window, cx: &mut Context<Self>) {
        let ports = {
            let model = self.model.read(cx);
            let known = model.object(&KindId::of(&object.resource), &object.key);
            known.map(|object| ports(object.json()))
        };
        let forwards = self.dock.read(cx).forwards().clone();
        dialogs::forward::open(&forwards, object, ports.unwrap_or_default(), window, cx);
    }

    #[cfg(test)]
    pub fn comparison<'a>(&self, cx: &'a App) -> Option<&'a Comparison> {
        match &self.page {
            Page::Comparison(page) => page.read(cx).comparison(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn kept_log<'a>(&self, cx: &'a App) -> Option<&'a Entity<LogView>> {
        self.dock.read(cx).log()
    }

    #[cfg(test)]
    pub fn shell_text(&self, cx: &App) -> Option<String> {
        self.dock.read(cx).shell_text(cx)
    }

    /// Returns the visible log that has the focus, or else any visible log.
    fn log(&self, window: &Window, cx: &App) -> Option<Entity<LogView>> {
        let kept = self.has_dock.then(|| self.dock.read(cx).log()).flatten();
        let details = self.details.as_ref();
        let detail = details.and_then(|details| details.read(cx).log());
        let has_focus = |log: &&Entity<LogView>| log.focus_handle(cx).contains_focused(window, cx);
        kept.filter(has_focus).or(detail).or(kept).cloned()
    }

    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let log = self.log(window, cx);
        let has_focus = |log: &Entity<LogView>| log.focus_handle(cx).contains_focused(window, cx);
        match (log, self.list()) {
            // The search of the page is more useful while another part has the focus.
            (Some(log), Some(_)) if has_focus(&log) => {
                log.update(cx, |log, cx| log.find(window, cx));
            }
            (_, Some(list)) => list.update(cx, |list, cx| list.find(window, cx)),
            (Some(log), None) => log.update(cx, |log, cx| log.find(window, cx)),
            (None, None) => {}
        }
    }

    pub fn step_match(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(log) = self.log(window, cx) {
            log.update(cx, |log, cx| log.step_match(step, cx));
        }
    }

    /// Removes the search, and then the details.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let log = self
            .log(window, cx)
            .filter(|log| log.focus_handle(cx).contains_focused(window, cx));
        if let Some(log) = log
            && log.update(cx, |log, cx| log.dismiss(window, cx))
        {
            return;
        }
        if let Page::Releases(page) = &self.page {
            page.update(cx, |page, cx| page.close_details(window, cx));
            return;
        }
        let list = self.list().cloned();
        let is_done = list.is_some_and(|list| list.update(cx, |list, cx| list.dismiss(window, cx)));
        if !is_done && self.details.is_some() {
            self.toggle_details(window, cx);
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        match &self.page {
            Page::List(list) => list.update(cx, |list, cx| list.watch(cx)),
            Page::Releases(page) => page.update(cx, |page, cx| page.read(cx)),
            Page::Empty | Page::Attention(_) | Page::Comparison(_) => {}
        }
    }

    fn render_page(&self) -> AnyElement {
        match &self.page {
            Page::Empty => div().into_any_element(),
            Page::List(list) => list.clone().into_any_element(),
            Page::Attention(page) => page.clone().into_any_element(),
            Page::Comparison(page) => page.clone().into_any_element(),
            Page::Releases(page) => page.clone().into_any_element(),
        }
    }

    /// Shows the details and the area at the bottom around a page. Without a connection,
    /// the shells and the changed YAML stay on the screen.
    fn render_content(
        &self,
        page: AnyElement,
        is_connected: bool,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let space = window.viewport_size() - size(sidebar::WIDTH, theme::TITLE_BAR_HEIGHT);
        let details = self.details.clone();
        let details = details.filter(|_| is_connected || self.has_changes(cx));
        let columns = h_resizable("columns")
            .child(
                resizable_panel()
                    .size_range(px(PAGE_WIDTH)..Pixels::MAX)
                    .child(page),
            )
            .children(details.map(|details| {
                resizable_panel()
                    .size(px(DETAILS_WIDTH))
                    .size_range(size_beside(DETAILS_WIDTHS, PAGE_WIDTH, space.width))
                    .flex_none()
                    .child(details)
            }));
        v_resizable("rows")
            .child(
                resizable_panel()
                    .size_range(px(PAGE_HEIGHT)..Pixels::MAX)
                    .child(columns),
            )
            .children(self.has_dock.then(|| {
                resizable_panel()
                    .size(px(DOCK_HEIGHT))
                    .size_range(size_beside(DOCK_HEIGHTS, PAGE_HEIGHT, space.height))
                    .flex_none()
                    .child(
                        div()
                            .size_full()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(self.dock.clone()),
                    )
            }))
    }

    /// Shows the state of a context without a connection.
    fn render_connection(&self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let name = model.context().name.clone();
        let connect = |label: &'static str| {
            Button::new("connect")
                .primary()
                .label(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.model.update(cx, ClusterModel::connect);
                }))
        };
        match model.connection() {
            Connection::Off => {
                let explanation = format!(
                    "Wheelhouse connects only when you ask for it. The address is {}.",
                    model.context().server
                );
                let warning = model.context().skips_verification;
                let warning = warning.then(|| no_verification(&name));
                let title = format!("{name} is not connected");
                explained(IconName::Unplug, title, explanation)
                    .content(empty_actions(
                        v_flex()
                            .w_full()
                            .items_center()
                            .gap_4()
                            .children(warning)
                            .child(connect("Connect")),
                    ))
                    .into_any_element()
            }
            Connection::Connecting(_) => v_flex()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .child(reading(format!("Connecting to {name}…"), cx)),
                )
                .child(
                    h_flex().justify_center().pb_16().child(
                        Button::new("cancel-connection")
                            .outline()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.update(cx, ClusterModel::disconnect);
                            })),
                    ),
                )
                .into_any_element(),
            Connection::Failed(error @ Error::ServerChanged { .. }) => {
                let select = Button::new("select-context")
                    .primary()
                    .label("Select the context again")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let shell = this.shell.clone();
                        // The window contains this view, so it changes afterwards.
                        window.defer(cx, move |window, cx| {
                            let _ = shell.update(cx, |shell, cx| shell.show_contexts(window, cx));
                        });
                    }));
                let title = format!("{name} leads to another server");
                explained(IconName::TriangleAlert, title, plain(error))
                    .content(empty_actions(select))
                    .into_any_element()
            }
            Connection::Failed(error) => {
                let advice = sign_in_again(error, model.context());
                let advice = advice.map(|command| {
                    v_flex()
                        .w_full()
                        .gap_2()
                        .text_color(cx.theme().muted_foreground)
                        .child(text!("Sign in again in a terminal, and then try again:"))
                        .child(commands("copy-sign-in", &[command.to_owned()], cx).text_left())
                });
                let title = format!("Cannot connect to {name}");
                explained(IconName::TriangleAlert, title, plain(error))
                    .content(empty_actions(
                        v_flex()
                            .w_full()
                            .items_center()
                            .gap_4()
                            .children(advice)
                            .child(connect("Try again")),
                    ))
                    .into_any_element()
            }
            Connection::On(_) => div().into_any_element(),
        }
    }
}

/// Explains the risk of a connection that accepts every certificate.
fn no_verification(name: &str) -> impl IntoElement {
    let text = format!(
        "{name} {NO_VERIFICATION}. The kubeconfig contains insecure-skip-tls-verify. \
         Another computer can pretend to be the cluster, and read your credentials."
    );
    let id = "no-verification";
    alert(id, IconName::ShieldAlert, AlertVariant::Warning, text).text_left()
}

/// Returns the command that renews the credentials of the program in the kubeconfig.
fn sign_in_again(error: &Error, context: &ClusterContext) -> Option<&'static str> {
    let program = match error {
        Error::Authentication { program, .. } => program.as_str(),
        Error::Unauthorized => context.program.as_deref()?,
        _ => return None,
    };
    let name = program.rsplit('/').next()?;
    match name {
        "aws" | "aws-iam-authenticator" => Some("aws sso login"),
        "gke-gcloud-auth-plugin" | "gcloud" => Some("gcloud auth login"),
        "kubelogin" => Some("az login"),
        "doctl" => Some("doctl auth init"),
        _ => None,
    }
}

impl Render for ClusterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_connected = self.model.read(cx).api().is_some();
        let page = if is_connected {
            self.render_page()
        } else {
            self.render_connection(cx)
        };
        let content = h_flex()
            .size_full()
            .items_stretch()
            .children(is_connected.then(|| self.sidebar.clone()))
            .child(div().flex_1().min_w_0().h_full().child(self.render_content(
                page,
                is_connected,
                window,
                cx,
            )));
        div().track_focus(&self.focus).size_full().child(content)
    }
}

#[cfg(test)]
mod tests {
    use wheelhouse_core::ProgramMessage;

    use super::*;
    use crate::testing::context;

    #[test]
    fn known_programs_have_a_command_for_the_sign_in() {
        let failure = |program: &str| Error::Authentication {
            program: program.to_owned(),
            message: ProgramMessage::invented("expired"),
        };
        let aws = context("a", "b", "c", Some("/opt/homebrew/bin/aws"));
        assert_eq!(sign_in_again(&failure("aws"), &aws), Some("aws sso login"));
        assert_eq!(
            sign_in_again(&Error::Unauthorized, &aws),
            Some("aws sso login")
        );
        assert_eq!(sign_in_again(&failure("my-login"), &aws), None);
        assert_eq!(sign_in_again(&Error::Forbidden(String::new()), &aws), None);
        let plain = context("a", "b", "c", None);
        assert_eq!(sign_in_again(&Error::Unauthorized, &plain), None);
    }
}
