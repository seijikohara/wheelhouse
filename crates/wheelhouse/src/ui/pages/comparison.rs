//! The comparison of the objects of two places.

mod results;

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        searchable_list::SearchableVec,
        select::{Select, SelectEvent, SelectState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::{
    Context as ClusterContext, Control, Error, Namespaces, Object, ObjectRef, Query, ResourceType,
};

use crate::{
    engine::Api,
    model::{ClusterEvent, ClusterModel, comparison::Comparison, kinds::plural},
    settings::Settings,
    theme::TITLE,
    ui::elements::{NO_VERIFICATION, button_caption, caption, no_verification_mark},
};

/// The width of a field for a namespace or a name in pixels.
const FIELD: f32 = 160.;
/// The width of a list of contexts or types in pixels.
const LIST: f32 = 200.;
/// All objects of a comparison are open if they have at most this number of fields.
const OPEN_FIELDS: usize = 40;

type Choice = Entity<SelectState<SearchableVec<SharedString>>>;

/// One of the two places.
struct Place {
    context: Choice,
    namespace: Entity<InputState>,
}

/// A finished comparison with the places at its start. The user can change the fields
/// afterwards.
struct Report {
    resource: ResourceType,
    /// The names of the two places, such as "staging, shop".
    places: [SharedString; 2],
    /// The context and the namespace of each place.
    origins: [(String, Option<String>); 2],
    comparison: Comparison,
}

enum State {
    /// The user did not compare yet.
    New,
    Working(Control),
    /// The reading of the place with this name failed.
    Failed(SharedString, Error),
    Ready(Box<Report>),
}

pub struct ComparisonPage {
    model: Entity<ClusterModel>,
    /// The contexts in the order of their list.
    contexts: Vec<ClusterContext>,
    resources: Vec<ResourceType>,
    kind: Choice,
    name: Entity<InputState>,
    places: [Place; 2],
    state: State,
    /// The connections to other contexts, by their identity.
    connections: HashMap<String, Arc<dyn Api>>,
    /// The names of the objects with visible fields.
    open: HashSet<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _work: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ComparisonPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Returns different texts for a list, because the list identifies its rows by them.
fn labels<T>(
    items: &[T],
    name: impl Fn(&T) -> String,
    detail: impl Fn(&T) -> String,
) -> Vec<SharedString> {
    let names: Vec<String> = items.iter().map(name).collect();
    let is_double = |name: &String| names.iter().filter(|other| *other == name).count() > 1;
    let labels = names.iter().zip(items).map(|(name, item)| {
        if is_double(name) {
            format!("{name} ({})", detail(item)).into()
        } else {
            name.clone().into()
        }
    });
    labels.collect()
}

fn kind_labels(resources: &[ResourceType]) -> Vec<SharedString> {
    labels(
        resources,
        |resource| plural(resource).to_string(),
        |resource| resource.group.clone(),
    )
}

/// Returns the selected position of a list.
fn position(choice: &Choice, cx: &App) -> Option<usize> {
    choice.read(cx).selected_index(cx).map(|index| index.row)
}

fn select(
    choice: &Choice,
    position: Option<usize>,
    window: &mut Window,
    cx: &mut Context<ComparisonPage>,
) {
    let index = position.map(IndexPath::new);
    choice.update(cx, |choice, cx| {
        choice.set_selected_index(index, window, cx);
    });
}

impl ComparisonPage {
    /// Creates the page. `object` limits the comparison to one object.
    pub fn new(
        model: Entity<ClusterModel>,
        object: Option<ObjectRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (context, namespaces, resources) = {
            let model = model.read(cx);
            let resources = model.resources().iter();
            let resources: Vec<_> = resources.map(|item| item.resource.clone()).collect();
            (
                model.context().clone(),
                model.namespaces().clone(),
                resources,
            )
        };
        let namespace = match namespaces {
            Namespaces::Some(names) => names.into_iter().next(),
            Namespaces::All => None,
        };
        let namespace = namespace.unwrap_or_else(|| context.namespace.clone());
        let kinds = SearchableVec::new(kind_labels(&resources));
        let list = |window: &mut Window, cx: &mut Context<Self>| {
            let items = SearchableVec::new(Vec::<SharedString>::new());
            cx.new(|cx| SelectState::new(items, None, window, cx).searchable(true))
        };
        let field = |text: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(text))
        };
        let places = [(); 2].map(|()| Place {
            context: list(window, cx),
            namespace: field(namespace.clone(), window, cx),
        });
        let kind = cx.new(|cx| SelectState::new(kinds, None, window, cx).searchable(true));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("All names"));
        let mut subscriptions = vec![cx.observe(&model, |_, _, cx| cx.notify())];
        for field in [&name, &places[0].namespace, &places[1].namespace] {
            subscriptions.push(cx.subscribe_in(
                field,
                window,
                |this: &mut Self, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.compare(window, cx);
                    }
                    cx.notify();
                },
            ));
        }
        for choice in [&kind, &places[0].context, &places[1].context] {
            subscriptions.push(cx.subscribe(choice, |_, _, _: &SelectEvent<_>, cx| cx.notify()));
        }
        let mut this = Self {
            model,
            contexts: Vec::new(),
            resources,
            kind,
            name,
            places,
            state: State::New,
            connections: HashMap::new(),
            open: HashSet::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _work: None,
            _subscriptions: subscriptions,
        };
        this.set_object(object, window, cx);
        let id = context.id();
        // The first place is the present context, and the second place is another one.
        let choose = move |contexts: &[ClusterContext]| {
            let same = contexts.iter().position(|item| item.id() == id);
            let other = contexts.iter().position(|item| item.id() != id);
            [same, other.or(same)]
        };
        this.read_contexts(choose, window, cx);
        this
    }

    /// Selects the object for the comparison, or all deployments.
    pub fn set_object(
        &mut self,
        object: Option<ObjectRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = match &object {
            Some(object) => {
                let mut resources = self.resources.iter();
                resources.position(|resource| *resource == object.resource)
            }
            None if position(&self.kind, cx).is_some() => return,
            None => {
                let mut resources = self.resources.iter();
                resources.position(|resource| resource.kind == "Deployment")
            }
        };
        select(&self.kind, position, window, cx);
        if let Some(object) = object {
            let name = object.name().to_owned();
            self.name
                .update(cx, |input, cx| input.set_value(name, window, cx));
            if let Some(namespace) = object.namespace() {
                for place in &self.places {
                    let namespace = namespace.to_owned();
                    place.namespace.update(cx, |input, cx| {
                        input.set_value(namespace, window, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    /// Reads the contexts. `choose` returns the positions of the selected contexts.
    fn read_contexts(
        &mut self,
        choose: impl FnOnce(&[ClusterContext]) -> [Option<usize>; 2] + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.model.read(cx).engine().clone();
        let files = Settings::get(cx).files.clone();
        let work = cx.background_spawn(async move { engine.contexts(&files) });
        cx.spawn_in(window, async move |this, cx| {
            let groups = work.await;
            // The user can close the page.
            let _ = this.update_in(cx, |this, window, cx| {
                let contexts = groups.into_iter().filter_map(|group| group.contexts.ok());
                this.contexts = contexts.flatten().collect();
                let names = labels(
                    &this.contexts,
                    |context| context.name.clone(),
                    |context| context.server.clone(),
                );
                for (index, position) in choose(&this.contexts).into_iter().enumerate() {
                    let choice = this.places[index].context.clone();
                    let names = SearchableVec::new(names.clone());
                    choice.update(cx, |choice, cx| choice.set_items(names, window, cx));
                    select(&choice, position, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Removes the selection of each context that leads to another server now. The user
    /// decides whether the new server is the right one.
    fn select_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = [0, 1].map(|index| self.context(index, cx).map(ClusterContext::id));
        let choose = move |contexts: &[ClusterContext]| {
            ids.map(|id| contexts.iter().position(|item| Some(item.id()) == id))
        };
        self.read_contexts(choose, window, cx);
        // The list of the contexts has the earlier server, too.
        self.model
            .update(cx, |_, cx| cx.emit(ClusterEvent::ServerChanged));
    }

    fn context(&self, index: usize, cx: &App) -> Option<&ClusterContext> {
        self.contexts
            .get(position(&self.places[index].context, cx)?)
    }

    fn resource(&self, cx: &App) -> Option<&ResourceType> {
        self.resources.get(position(&self.kind, cx)?)
    }

    fn namespace(&self, index: usize, cx: &App) -> String {
        let namespace = self.places[index].namespace.read(cx);
        namespace.value().trim().to_owned()
    }

    /// Returns whether both places are complete.
    fn is_ready(&self, cx: &App) -> bool {
        let Some(resource) = self.resource(cx) else {
            return false;
        };
        (0..2).all(|index| {
            let has_namespace = !resource.is_namespaced || !self.namespace(index, cx).is_empty();
            has_namespace && self.context(index, cx).is_some()
        })
    }

    /// Reads the objects of both places, and compares them.
    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_ready(cx) {
            return;
        }
        let Some(resource) = self.resource(cx).cloned() else {
            return;
        };
        let name = self.name.read(cx).value().trim().to_owned();
        let control = Control::default();
        let mut names = Vec::new();
        let mut origins = Vec::new();
        let mut works = Vec::new();
        for index in 0..2 {
            let Some(context) = self.context(index, cx).cloned() else {
                return;
            };
            let namespace = resource.is_namespaced.then(|| self.namespace(index, cx));
            names.push(SharedString::from(match &namespace {
                Some(namespace) => format!("{}, {namespace}", context.name),
                None => context.name.clone(),
            }));
            origins.push((context.id(), namespace.clone()));
            let query = Query {
                namespaces: namespace.map_or(Namespaces::All, |name| Namespaces::Some(vec![name])),
                fields: (!name.is_empty()).then(|| format!("metadata.name={name}")),
                ..Query::default()
            };
            let work = self.reading(context, resource.clone(), query, &control, cx);
            works.push(cx.background_spawn(async move { work() }));
        }
        self.state = State::Working(control);
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            let mut objects = Vec::new();
            let mut failure = None;
            for (index, work) in works.into_iter().enumerate() {
                match work.await {
                    Ok((api, items)) => objects.push((api, items)),
                    Err(error) => {
                        failure = Some((names[index].clone(), error));
                        break;
                    }
                }
            }
            // The user can close the page.
            let _ = this.update_in(cx, |this, window, cx| {
                for ((id, _), (api, _)) in origins.iter().zip(&objects) {
                    this.connections.insert(id.clone(), api.clone());
                }
                if matches!(failure, Some((_, Error::ServerChanged { .. }))) {
                    this.select_again(window, cx);
                }
                this.state = match (failure, objects.as_slice()) {
                    (Some((place, error)), _) => State::Failed(place, error),
                    (None, [(_, left), (_, right)]) => {
                        let comparison = Comparison::new(left, right);
                        this.open.clear();
                        if comparison.field_count() <= OPEN_FIELDS {
                            let names = comparison.different.iter().map(|(name, _)| name.clone());
                            this.open.extend(names);
                        }
                        let mut origins = origins.into_iter();
                        let mut names = names.into_iter();
                        State::Ready(Box::new(Report {
                            resource,
                            places: std::array::from_fn(|_| names.next().unwrap_or_default()),
                            origins: std::array::from_fn(|_| origins.next().unwrap_or_default()),
                            comparison,
                        }))
                    }
                    _ => State::New,
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Returns the work that connects to a context, and reads its objects.
    fn reading(
        &self,
        context: ClusterContext,
        resource: ResourceType,
        query: Query,
        control: &Control,
        cx: &App,
    ) -> impl FnOnce() -> Result<(Arc<dyn Api>, Vec<Object>), Error> + Send + 'static {
        let model = self.model.read(cx);
        let id = context.id();
        let known = if id == model.id() {
            model.api()
        } else {
            self.connections.get(&id).cloned()
        };
        let (engine, control) = (model.engine().clone(), control.clone());
        move || {
            let api = match known {
                Some(api) => api,
                // The page only reads, so the connection refuses all changes.
                None => engine.connect(&context, true, &control)?,
            };
            let objects = api.objects(&resource, &query, &control)?;
            Ok((api, objects))
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let State::Working(control) = &self.state {
            control.cancel();
        }
        self._work = None;
        self.state = State::New;
        cx.notify();
    }

    fn render_place(&self, index: usize, is_namespaced: bool) -> impl IntoElement + use<> {
        const NAMES: [[&str; 3]; 2] = [
            ["left-context", "Left context", "Left namespace"],
            ["right-context", "Right context", "Right namespace"],
        ];
        let [id, context, namespace] = NAMES[index];
        let place = &self.places[index];
        h_flex()
            .gap_2()
            .child(
                div().w(px(LIST)).child(
                    Select::new(&place.context)
                        .id(id)
                        .placeholder("Context")
                        .accessibility_label(context),
                ),
            )
            .children(is_namespaced.then(|| {
                div()
                    .w(px(FIELD))
                    .child(Input::new(&place.namespace).aria_label(namespace))
            }))
    }

    /// Names the selected contexts that accept every certificate. The comparison sends
    /// the credentials of the user to both servers.
    fn render_warnings(&self, cx: &App) -> Vec<AnyElement> {
        let selected = [0, 1].map(|index| self.context(index, cx));
        let is_double = selected[0].map(ClusterContext::id) == selected[1].map(ClusterContext::id);
        let contexts = selected.into_iter().take(if is_double { 1 } else { 2 });
        let warnings = contexts.enumerate().filter_map(|(index, context)| {
            let context = context.filter(|context| context.skips_verification)?;
            let text = format!("{} {NO_VERIFICATION}", context.name);
            let warning = h_flex()
                .id(("no-verification", index))
                .test_support()
                .role(Role::Note)
                .aria_label(text.clone())
                .gap_1p5()
                .child(no_verification_mark(cx))
                .child(button_caption(text, cx));
            Some(warning.into_any_element())
        });
        warnings.collect()
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_namespaced = self
            .resource(cx)
            .is_none_or(|resource| resource.is_namespaced);
        let is_working = matches!(self.state, State::Working(_));
        let button = if is_working {
            Button::new("stop-comparison")
                .outline()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("start-comparison")
                .primary()
                .label("Compare")
                .disabled(!self.is_ready(cx))
                .on_click(cx.listener(|this, _, window, cx| this.compare(window, cx)))
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().w(px(LIST)).child(
                            Select::new(&self.kind)
                                .id("comparison-kind")
                                .placeholder("Type")
                                .accessibility_label("Type"),
                        ),
                    )
                    .child(
                        div()
                            .w(px(FIELD))
                            .child(Input::new(&self.name).aria_label("Name")),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .child(self.render_place(0, is_namespaced))
                    .child(caption("with", cx))
                    .child(self.render_place(1, is_namespaced))
                    .child(button),
            )
            .children(self.render_warnings(cx))
    }

    #[cfg(test)]
    pub fn comparison(&self) -> Option<&Comparison> {
        match &self.state {
            State::Ready(report) => Some(&report.comparison),
            _ => None,
        }
    }
}

impl Render for ComparisonPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = "Compare";
        v_flex()
            .id("comparison")
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .flex_none()
                    .gap_4()
                    .px_4()
                    .pt_3()
                    .pb_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .id("comparison-title")
                            .role(Role::Heading)
                            .aria_label(title)
                            .text_size(TITLE)
                            .font_semibold()
                            .child(title),
                    )
                    .child(self.render_form(cx)),
            )
            .child(div().flex_1().min_h_0().child(self.render_results(cx)))
    }
}
