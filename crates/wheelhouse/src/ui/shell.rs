//! The window with the title bar, the open clusters, and the list of contexts.

use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

use futures_util::future::join_all;
use gpui_kit::{
    App, AppContext as _, Context as ViewContext, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Pixels, Render,
    ScrollHandle, Stateful, Styled as _, Subscription, Task, WeakEntity, Window,
    component::{ActiveTheme as _, WindowExt as _, v_flex},
    div,
    prelude::FluentBuilder as _,
    px,
};
use wheelhouse_core::Context;

use super::{
    ClusterView,
    contexts::ContextsPage,
    dialogs::{self, manifest::ManifestDialog, upgrade::UpgradeDialog},
    elements::plain,
    held_keys,
    namespaces::NamespacePicker,
    notices,
};
use crate::{
    actions::{
        About, ApplyManifest, CloseWindow, Dismiss, Find, LargerText, Minimize, NextCluster,
        NextMatch, PreviousCluster, PreviousMatch, Quit, Reconnect, Refresh, ResetTextSize,
        SelectNamespaces, ShowAttention, ShowCommands, ShowComparison, ShowContexts,
        ShowDeployments, ShowNodes, ShowPods, ShowReleases, ShowServices, ShowSettings,
        SmallerText, ToggleDetails, ToggleDock, ToggleProtection, WINDOW_CONTEXT, Zoom,
    },
    engine::{ContextGroup, Engine},
    model::{ActiveChange, ClusterEvent, ClusterModel, Destination, KindId},
    settings::{Settings, Values},
    theme,
};

/// The height of the line above the window of a protected cluster.
const PROTECTION_LINE: f32 = 3.;

/// The answer to the question whether the window can close.
enum Closing {
    No,
    /// The question is on the screen.
    Asked,
    /// The window shows that the app waits for Helm.
    Waiting {
        _task: Task<()>,
    },
    /// The user accepts the loss of the work.
    Agreed,
}

/// The content of the window.
pub struct Shell {
    focus: FocusHandle,
    engine: Arc<dyn Engine>,
    pub(super) groups: Vec<ContextGroup>,
    pub(super) is_reading: bool,
    /// The added files of the latest reading.
    files: Vec<PathBuf>,
    pub(super) tabs: Vec<Entity<ClusterView>>,
    /// The position of the visible cluster. `None` shows the list of contexts.
    pub(super) active: Option<usize>,
    /// The part of the tabs that the window shows.
    pub(super) tab_scroll: ScrollHandle,
    /// The width of the visible part of the tabs in the latest drawing.
    pub(super) tab_width: Cell<Pixels>,
    contexts: Entity<ContextsPage>,
    /// The open list of namespaces.
    pub(super) namespaces: Option<Entity<NamespacePicker>>,
    /// The latest dialog for new YAML.
    pub(super) manifest: Option<WeakEntity<ManifestDialog>>,
    upgrade: Option<WeakEntity<UpgradeDialog>>,
    closing: Closing,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shell {
    /// Creates the content of the window. All values come from `engine`.
    pub fn new(engine: Arc<dyn Engine>, window: &mut Window, cx: &mut ViewContext<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply(window.appearance(), cx);
            }),
            cx.on_focus_lost(window, Self::keep_focus),
            cx.observe_global_in::<Settings>(window, |this, window, cx| {
                if this.files != Settings::get(cx).files {
                    this.read_contexts(window, cx);
                }
                cx.notify();
            }),
        ];
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // Without the content, nothing can delay the end.
            let answer = closing.update(cx, |shell, cx| shell.can_close(window, cx));
            answer.unwrap_or(true)
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let shell = cx.weak_entity();
        let mut this = Self {
            focus,
            engine,
            groups: Vec::new(),
            is_reading: false,
            files: Vec::new(),
            tabs: Vec::new(),
            active: None,
            tab_scroll: ScrollHandle::new(),
            tab_width: Cell::default(),
            contexts: cx.new(|cx| ContextsPage::new(shell, window, cx)),
            namespaces: None,
            manifest: None,
            upgrade: None,
            closing: Closing::No,
            _subscriptions: subscriptions,
        };
        this.read_contexts(window, cx);
        this
    }

    /// Returns the visible cluster.
    pub fn cluster(&self) -> Option<&Entity<ClusterView>> {
        self.tabs.get(self.active?)
    }

    /// Returns the model of the visible cluster, if it has a connection.
    fn connected_model(&self, cx: &App) -> Option<Entity<ClusterModel>> {
        self.model(cx)
            .filter(|model| model.read(cx).api().is_some())
    }

    pub(super) fn model(&self, cx: &App) -> Option<Entity<ClusterModel>> {
        Some(self.cluster()?.read(cx).model().clone())
    }

    /// Reads the contexts. The tabs of the previous start return without a connection.
    pub(super) fn read_contexts(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        self.is_reading = true;
        cx.notify();
        let engine = self.engine.clone();
        let files = Settings::get(cx).files.clone();
        self.files.clone_from(&files);
        let work = cx.background_spawn(async move { engine.contexts(&files) });
        cx.spawn_in(window, async move |this, cx| {
            let groups = work.await;
            // The window can be closed.
            let _ = this.update_in(cx, |this, window, cx| {
                let is_first = this.groups.is_empty();
                this.groups = groups;
                this.is_reading = false;
                if is_first {
                    this.restore_tabs(window, cx);
                }
                this.contexts.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        })
        .detach();
    }

    /// Returns all contexts that the app can connect to.
    pub(super) fn known_contexts(&self) -> impl Iterator<Item = &Context> {
        self.groups
            .iter()
            .filter_map(|group| group.contexts.as_ref().ok())
            .flatten()
    }

    fn restore_tabs(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        let ids = Settings::get(cx).tabs.clone();
        let contexts: Vec<Context> = ids
            .iter()
            .filter_map(|id| self.known_contexts().find(|context| context.id() == *id))
            .cloned()
            .collect();
        for context in contexts {
            self.add_tab(context, window, cx);
        }
        self.active = (!self.tabs.is_empty()).then_some(0);
        self.focus_content(window, cx);
    }

    fn add_tab(&mut self, context: Context, window: &mut Window, cx: &mut ViewContext<Self>) {
        let engine = self.engine.clone();
        let model = cx.new(|cx| ClusterModel::new(engine, context, cx));
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &model,
            window,
            |this, model, event, window, cx| match event {
                ClusterEvent::ServerChanged => this.read_contexts(window, cx),
                ClusterEvent::CreateAgain(objects) => {
                    match dialogs::manifest::open_again(model, objects, window, cx) {
                        Ok(dialog) => this.manifest = Some(dialog),
                        Err(error) => notices::refuse(plain(&error), window, cx),
                    }
                }
                ClusterEvent::UpgradeRelease(content) => {
                    this.upgrade = Some(dialogs::upgrade::open(model, content, window, cx));
                }
                _ => {}
            },
        )
        .detach();
        let shell = cx.weak_entity();
        self.tabs
            .push(cx.new(|cx| ClusterView::new(model, shell, window, cx)));
    }

    fn save_tabs(&self, cx: &mut ViewContext<Self>) {
        let ids = self
            .tabs
            .iter()
            .map(|tab| tab.read(cx).model().read(cx).id().to_owned());
        let ids = ids.collect();
        Settings::update(cx, |values| values.tabs = ids);
    }

    /// Shows a context, and connects to it.
    pub fn open(&mut self, context: &Context, window: &mut Window, cx: &mut ViewContext<Self>) {
        let id = context.id();
        let known = self
            .tabs
            .iter()
            .position(|tab| tab.read(cx).model().read(cx).id() == id);
        let position = known.unwrap_or_else(|| {
            self.add_tab(context.clone(), window, cx);
            self.save_tabs(cx);
            self.tabs.len() - 1
        });
        self.select(position, window, cx);
        let model = self.tabs[position].read(cx).model().clone();
        if model.read(cx).api().is_none() {
            model.update(cx, ClusterModel::connect);
        }
    }

    pub(super) fn select(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) {
        self.active = Some(position).filter(|position| *position < self.tabs.len());
        self.tab_scroll.scroll_to_item(position);
        self.namespaces = None;
        self.focus_content(window, cx);
        cx.notify();
    }

    fn step(&mut self, distance: isize, window: &mut Window, cx: &mut ViewContext<Self>) {
        let count = self.tabs.len() as isize;
        if count > 0 {
            let position = self.active.map_or(0, |active| active as isize + distance);
            self.select(position.rem_euclid(count) as usize, window, cx);
        }
    }

    /// Returns the changes by Helm that cannot store their state after a stop, with the names
    /// of their clusters.
    fn unstoppable_changes(&self, cx: &App) -> Vec<(String, Rc<ActiveChange>)> {
        let models = self.tabs.iter().map(|tab| tab.read(cx).model().read(cx));
        let changes = models.flat_map(|model| {
            let changes = model.running_changes();
            changes.map(|change| (model.context().name.clone(), change))
        });
        let is_unstoppable = |change: &ActiveChange| {
            let helm = change.helm.as_ref();
            helm.is_some_and(|helm| !helm.stores_state())
        };
        changes
            .filter(|(_, change)| is_unstoppable(change))
            .collect()
    }

    /// Returns whether the window can close now. The app asks before it quits, too.
    /// If the user would lose work, the window shows a question instead.
    pub fn can_close(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) -> bool {
        let manifest = self.manifest.as_ref().and_then(WeakEntity::upgrade);
        let upgrade = self.upgrade.as_ref().and_then(WeakEntity::upgrade);
        let reasons: Vec<String> = self
            .tabs
            .iter()
            .flat_map(|tab| tab.read(cx).unfinished_work(cx))
            .chain(manifest.and_then(|manifest| manifest.read(cx).unfinished_work(cx)))
            .chain(upgrade.and_then(|upgrade| upgrade.read(cx).unfinished_work(cx)))
            .collect();
        let can_quit = reasons.is_empty() && self.unstoppable_changes(cx).is_empty();
        if can_quit || matches!(self.closing, Closing::Agreed) {
            return true;
        }
        // The Dock and a logout can ask while another app is in front.
        cx.activate(true);
        window.activate_window();
        if matches!(self.closing, Closing::Asked | Closing::Waiting { .. }) {
            return false;
        }
        if reasons.is_empty() {
            self.quit_after_helm(window, cx);
            return false;
        }
        self.closing = Closing::Asked;
        let (staying, leaving) = (cx.weak_entity(), cx.weak_entity());
        dialogs::leave::Question::quit(reasons)
            .on_stay(move |_, cx| {
                // The window can be closed.
                let _ = staying.update(cx, |shell, _| shell.closing = Closing::No);
            })
            .ask(
                move |window, cx| {
                    let _ = leaving.update(cx, |shell, cx| shell.quit_after_helm(window, cx));
                },
                window,
                cx,
            );
        false
    }

    /// Quits the app after the end of the changes that must not stop. The user can stop them,
    /// because Helm can wait for the cluster without a limit.
    fn quit_after_helm(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        let changes = self.unstoppable_changes(cx);
        if changes.is_empty() {
            self.quit(window, cx);
            return;
        }
        let ends = join_all(changes.iter().map(|(_, change)| change.end()));
        let changes: Vec<_> = changes
            .into_iter()
            .filter_map(|(cluster, change)| Some((cluster, change.helm.clone()?)))
            .collect();
        let (staying, leaving) = (cx.weak_entity(), cx.weak_entity());
        let dialog = dialogs::leave::Question::wait_for_helm(&changes)
            .on_stay(move |_, cx| {
                // The window can be closed.
                let _ = staying.update(cx, |shell, _| shell.closing = Closing::No);
            })
            .ask(
                move |window, cx| {
                    let _ = leaving.update(cx, |shell, cx| shell.quit(window, cx));
                },
                window,
                cx,
            );
        let task = cx.spawn_in(window, async move |this, cx| {
            let are_successful = ends.await.into_iter().all(|is_successful| is_successful);
            let _ = this.update_in(cx, |this, window, cx| {
                window.close_dialog_by_id(dialog, cx);
                if are_successful {
                    this.quit(window, cx);
                } else {
                    // The window shows the reason of the failure.
                    this.closing = Closing::No;
                }
            });
        });
        self.closing = Closing::Waiting { _task: task };
    }

    /// Stops all changes, and closes the window. The app quits after its window closed.
    fn quit(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        self.closing = Closing::Agreed;
        for tab in &self.tabs {
            let model = tab.read(cx).model().read(cx);
            model.running_changes().for_each(|change| change.stop());
        }
        window.remove_window();
    }

    /// Closes a cluster. Asks first if the user would lose changed YAML.
    pub(super) fn ask_to_close_tab(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) {
        let Some(tab) = self.tabs.get(position).cloned() else {
            return;
        };
        if !tab.read(cx).has_changes(cx) {
            self.close_tab(position, window, cx);
            return;
        }
        // The user sees the text that the answer is about.
        self.select(position, window, cx);
        let shell = cx.weak_entity();
        dialogs::leave::Question::yaml().ask(
            move |window, cx| {
                // The window can be closed.
                let _ = shell.update(cx, |shell, cx| {
                    let position = shell.tabs.iter().position(|open| *open == tab);
                    if let Some(position) = position {
                        shell.close_tab(position, window, cx);
                    }
                });
            },
            window,
            cx,
        );
    }

    /// Closes a cluster. All its logs, shells, and forwarded ports end.
    fn close_tab(&mut self, position: usize, window: &mut Window, cx: &mut ViewContext<Self>) {
        if position >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(position);
        let model = tab.read(cx).model().clone();
        model.update(cx, ClusterModel::disconnect);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > position => Some(active - 1),
            Some(active) => Some(active.min(self.tabs.len() - 1)),
            None => None,
        };
        self.save_tabs(cx);
        self.focus_content(window, cx);
        cx.notify();
    }

    /// Focuses the page after the focused element disappeared. Without a focus, no
    /// keyboard shortcut would work.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        if !window.has_active_dialog(cx) {
            self.focus_content(window, cx);
        }
    }

    fn focus_content(&self, window: &mut Window, cx: &mut ViewContext<Self>) {
        match self.cluster() {
            Some(cluster) => cluster.update(cx, |cluster, cx| cluster.focus_page(window, cx)),
            None => self.contexts.focus_handle(cx).focus(window, cx),
        }
    }

    pub(super) fn show_contexts(&mut self, window: &mut Window, cx: &mut ViewContext<Self>) {
        self.active = None;
        self.focus_content(window, cx);
        cx.notify();
    }

    /// Lets the user add a kubeconfig file.
    pub(super) fn choose_file(&self, cx: &mut ViewContext<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            cx.update(|cx| add_files(paths, cx));
        })
        .detach();
    }

    fn update_cluster(
        &self,
        cx: &mut ViewContext<Self>,
        update: impl FnOnce(&mut ClusterView, &mut ViewContext<ClusterView>),
    ) {
        if let Some(cluster) = self.cluster() {
            cluster.update(cx, update);
        }
    }

    fn show(&self, destination: Destination, cx: &mut ViewContext<Self>) {
        if let Some(model) = self.model(cx) {
            model.update(cx, |model, cx| model.show(destination, cx));
        }
    }

    fn show_kind(&self, group: &str, kind: &str, cx: &mut ViewContext<Self>) {
        let id = KindId::new(group, kind);
        let model = self.model(cx);
        let resource = model.and_then(|model| Some(model.read(cx).resource(&id)?.resource.clone()));
        if let Some(resource) = resource {
            self.show(Destination::Kind(resource), cx);
        }
    }

    /// Adds the commands of the app.
    fn add_app_commands(
        &self,
        element: Stateful<gpui_kit::Div>,
        cx: &mut ViewContext<Self>,
    ) -> Stateful<gpui_kit::Div> {
        element
            .on_action(|_: &Quit, _, cx| cx.quit())
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                if this.can_close(window, cx) {
                    window.remove_window();
                }
            }))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .on_action(|_: &About, window, cx| dialogs::about::open(window, cx))
            .on_action(cx.listener(|_, _: &ShowSettings, window, cx| {
                dialogs::settings::open(&cx.entity(), window, cx);
            }))
            .on_action(|_: &LargerText, _, cx| {
                Settings::update(cx, |values| values.change_text_size(true));
            })
            .on_action(|_: &SmallerText, _, cx| {
                Settings::update(cx, |values| values.change_text_size(false));
            })
            .on_action(|_: &ResetTextSize, _, cx| Settings::update(cx, Values::reset_text_size))
            .on_action(cx.listener(|this, _: &ShowCommands, window, cx| {
                this.show_commands(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowContexts, window, cx| {
                this.show_contexts(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextCluster, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousCluster, window, cx| {
                this.step(-1, window, cx);
            }))
    }

    /// Adds the commands of the visible cluster.
    fn add_cluster_commands(
        &self,
        element: Stateful<gpui_kit::Div>,
        cx: &mut ViewContext<Self>,
    ) -> Stateful<gpui_kit::Div> {
        element
            .on_action(cx.listener(|this, _: &ShowAttention, _, cx| {
                this.show(Destination::Attention, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowPods, _, cx| this.show_kind("", "Pod", cx)))
            .on_action(cx.listener(|this, _: &ShowDeployments, _, cx| {
                this.show_kind("apps", "Deployment", cx);
            }))
            .on_action(cx.listener(|this, _: &ShowServices, _, cx| {
                this.show_kind("", "Service", cx);
            }))
            .on_action(cx.listener(|this, _: &ShowNodes, _, cx| this.show_kind("", "Node", cx)))
            .on_action(cx.listener(|this, _: &ShowReleases, _, cx| {
                this.show(Destination::Releases, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowComparison, _, cx| {
                this.show(Destination::Comparison(None), cx);
            }))
            .on_action(cx.listener(|this, _: &Reconnect, _, cx| {
                if let Some(model) = this.model(cx) {
                    model.update(cx, ClusterModel::reconnect);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleProtection, window, cx| {
                if let Some(model) = this.model(cx) {
                    dialogs::protection::toggle(&model, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNamespaces, window, cx| {
                this.toggle_namespaces(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleDetails, window, cx| {
                this.update_cluster(cx, |cluster, cx| cluster.toggle_details(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleDock, window, cx| {
                this.update_cluster(cx, |cluster, cx| cluster.toggle_dock(window, cx));
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| {
                if this.active.is_none() {
                    this.contexts.update(cx, |page, cx| page.find(window, cx));
                }
                this.update_cluster(cx, |cluster, cx| cluster.find(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ApplyManifest, window, cx| {
                if let Some(model) = this.connected_model(cx) {
                    this.manifest = Some(dialogs::manifest::open(&model, window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &NextMatch, window, cx| {
                this.update_cluster(cx, |cluster, cx| cluster.step_match(1, window, cx));
            }))
            .on_action(cx.listener(|this, _: &PreviousMatch, window, cx| {
                this.update_cluster(cx, |cluster, cx| cluster.step_match(-1, window, cx));
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                this.update_cluster(cx, |cluster, cx| cluster.dismiss(window, cx));
            }))
            .on_action(cx.listener(|this, _: &Refresh, window, cx| {
                if this.active.is_none() {
                    this.read_contexts(window, cx);
                }
                this.update_cluster(cx, |cluster, cx| cluster.refresh(window, cx));
            }))
    }
}

/// Adds kubeconfig files to the settings.
pub fn add_files(paths: Vec<PathBuf>, cx: &mut App) {
    Settings::update(cx, |values| {
        for path in paths {
            if !values.files.contains(&path) {
                values.files.push(path);
            }
        }
    });
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut ViewContext<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let content = v_flex()
            .id("window")
            .key_context(WINDOW_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(held_keys::press_popover_button)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground);
        let content = self.add_app_commands(content, cx);
        let is_protected = self
            .model(cx)
            .is_some_and(|model| model.read(cx).is_protected(cx));
        let page = match self.cluster() {
            Some(cluster) => cluster.clone().into_any_element(),
            None => self.contexts.clone().into_any_element(),
        };
        self.add_cluster_commands(content, cx)
            .child(self.render_title_bar(cx))
            .child(div().flex_1().min_h_0().w_full().child(page))
            .when(is_protected, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(PROTECTION_LINE))
                        .bg(theme::lamp(cx)),
                )
            })
    }
}
