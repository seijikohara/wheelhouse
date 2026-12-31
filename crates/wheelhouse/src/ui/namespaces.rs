//! The list for the selection of namespaces.

use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div, px,
};
use wheelhouse_core::Namespaces;

use super::{Shell, elements::caption, held_keys};
use crate::{model::ClusterModel, theme::BODY};

const WIDTH: f32 = 300.;
const LIST_HEIGHT: f32 = 320.;

/// Selects one namespace with a click, or several with their check boxes.
pub struct NamespacePicker {
    model: Entity<ClusterModel>,
    shell: WeakEntity<Shell>,
    search: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl NamespacePicker {
    pub fn open(
        model: Entity<ClusterModel>,
        shell: WeakEntity<Shell>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or type a namespace"));
        let picker = cx.new(|cx| Self {
            _subscriptions: [
                cx.subscribe_in(&search, window, Self::handle),
                cx.observe(&model, |_, _, cx| cx.notify()),
            ],
            model,
            shell,
            search: search.clone(),
        });
        // The popover takes the focus when it appears.
        window.defer(cx, move |window, cx| {
            search.update(cx, |search, cx| search.focus(window, cx));
        });
        picker
    }

    fn handle(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    }

    /// Selects the first name for the Return key in the search.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !held_keys::is_return(event) || !self.search.focus_handle(cx).is_focused(window) {
            return;
        }
        cx.stop_propagation();
        let typed = self.search.read(cx).value().trim().to_owned();
        // The user can lack the permission to list namespaces, so a complete name also works.
        let name = self.names(cx).into_iter().next().unwrap_or(typed);
        if !name.is_empty() {
            self.choose(Namespaces::Some(vec![name]), window, cx);
        }
    }

    /// Returns the names that match the search.
    fn names(&self, cx: &App) -> Vec<String> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut names = self.model.read(cx).namespace_names();
        names.retain(|name| name.contains(&query));
        names
    }

    fn choose(&self, namespaces: Namespaces, window: &mut Window, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.set_namespaces(namespaces, cx));
        let shell = self.shell.clone();
        window.defer(cx, move |window, cx| {
            // The window can be closed.
            let _ = shell.update(cx, |shell, cx| shell.toggle_namespaces(window, cx));
        });
    }

    fn toggle(&self, name: &str, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            let mut names = match model.namespaces() {
                Namespaces::All => Vec::new(),
                Namespaces::Some(names) => names.clone(),
            };
            match names.iter().position(|other| other == name) {
                // Without a namespace, the window would have no content.
                Some(_) if names.len() == 1 => return,
                Some(position) => {
                    names.remove(position);
                }
                None => names.push(name.to_owned()),
            }
            names.sort();
            model.set_namespaces(Namespaces::Some(names), cx);
        });
    }
}

impl Render for NamespacePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let names = self.names(cx);
        let selected = self.model.read(cx).namespaces().clone();
        let is_empty = names.is_empty();
        let rows = names.into_iter().enumerate().map(|(index, name)| {
            let is_selected = matches!(&selected, Namespaces::Some(names) if names.contains(&name));
            let label = SharedString::from(name.clone());
            let theme = cx.theme();
            let hover = theme.list_hover;
            // The row contains a check box, so the row cannot be a `Button`.
            h_flex()
                .id(("namespace", index))
                .role(Role::Button)
                .aria_label(label.clone())
                .h_8()
                .px_2()
                .gap_2()
                .rounded(theme.radius)
                .hover(|this| this.bg(hover))
                .child(
                    Checkbox::new(("namespace-check", index))
                        .checked(is_selected)
                        .accessibility_label(format!("Also show {name}"))
                        .on_change(cx.listener({
                            let name = name.clone();
                            move |this, _: &bool, _, cx| {
                                cx.stop_propagation();
                                this.toggle(&name, cx);
                            }
                        })),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.choose(Namespaces::Some(vec![name.clone()]), window, cx);
                }))
        });
        let rows: Vec<_> = rows.collect();
        // The key that opened the list can still be down.
        held_keys::ignore_in_dialog(v_flex())
            .on_key_down(cx.listener(Self::on_key_down))
            .w(px(WIDTH))
            .p_2()
            .gap_2()
            .text_size(BODY)
            .child(Input::new(&self.search).small())
            .child(
                Button::new("all-namespaces")
                    .ghost()
                    .small()
                    .justify_start()
                    .label("All namespaces")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.choose(Namespaces::All, window, cx);
                    })),
            )
            .child(
                v_flex()
                    .id("namespace-list")
                    .max_h(px(LIST_HEIGHT))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(
                is_empty.then(|| {
                    caption("Press Return to show the namespace with this name", cx).px_2()
                }),
            )
    }
}
