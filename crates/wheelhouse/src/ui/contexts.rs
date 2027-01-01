//! The list of contexts, which is the first page.

use gpui_kit::{
    AnyElement, App, AppContext as _, Context as ViewContext, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
        alert::AlertVariant,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Timestamp;
use wheelhouse_core::Context;

use super::{
    Shell,
    elements::{
        Described as _, NO_VERIFICATION, alert, button_caption, button_code, caption,
        empty_actions, explained, icon_button, no_verification_mark, plain, reading, scroll_area,
    },
};
use crate::{
    assets::IconName,
    engine::ContextGroup,
    format,
    settings::Settings,
    theme::{BODY, CAPTION, TITLE, mark},
};

const WIDTH: f32 = 880.;
const SEARCH_WIDTH: f32 = 240.;
const ROW_HEIGHT: f32 = 52.;
/// How much more a note shrinks than the name of the context.
const NOTE_SHRINK: f32 = 1000.;

pub struct ContextsPage {
    shell: WeakEntity<Shell>,
    search: Entity<InputState>,
    scroll: ScrollHandle,
    _search_events: Subscription,
}

impl Focusable for ContextsPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl ContextsPage {
    pub fn new(shell: WeakEntity<Shell>, window: &mut Window, cx: &mut ViewContext<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search contexts"));
        Self {
            shell,
            _search_events: cx.subscribe_in(&search, window, Self::handle),
            search,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn find(&self, window: &mut Window, cx: &mut ViewContext<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    fn handle(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) {
        match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let first = self
                    .groups(cx)
                    .into_iter()
                    .find_map(|(_, contexts)| contexts.ok()?.into_iter().next());
                if let Some(context) = first {
                    self.open(context, window, cx);
                }
            }
            _ => {}
        }
    }

    fn open(&self, context: Context, window: &mut Window, cx: &mut ViewContext<Self>) {
        let shell = self.shell.clone();
        // The shell renders this page, so it cannot change during the event.
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open(&context, window, cx));
        });
    }

    /// Returns the groups with the contexts that match the search.
    #[allow(
        clippy::type_complexity,
        reason = "the type has one use, and a name would only repeat the documentation"
    )]
    fn groups(
        &self,
        cx: &App,
    ) -> Vec<(ContextGroup, Result<Vec<Context>, wheelhouse_core::Error>)> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let Some(shell) = self.shell.upgrade() else {
            return Vec::new();
        };
        let groups = shell.read(cx).groups.iter().map(|group| {
            let contexts = group.contexts.clone().map(|contexts| {
                let matches = |context: &Context| {
                    context.name.to_lowercase().contains(&query)
                        || context.server.to_lowercase().contains(&query)
                };
                contexts.into_iter().filter(matches).collect()
            });
            (group.clone(), contexts)
        });
        groups.collect()
    }

    fn render_context(
        &self,
        index: (usize, usize),
        context: Context,
        cx: &mut ViewContext<Self>,
    ) -> impl IntoElement + use<> {
        let values = Settings::get(cx);
        let id = context.id();
        let is_protected = values.is_protected(&context);
        let used_at = values
            .contexts
            .get(&id)
            .and_then(|values| Timestamp::from_second(values.used_at?).ok());
        let color = mark(usize::from(values.color(&id)), cx);
        let theme = cx.theme();
        let sign_in = match &context.program {
            Some(program) => format!("Signs in with {program}"),
            None => "Signs in with the kubeconfig".to_owned(),
        };
        let server = if context.server.is_empty() {
            "No address in the kubeconfig".to_owned()
        } else {
            context.server.clone()
        };
        let warning = context.skips_verification.then_some(NO_VERIFICATION);
        let label = [format!("Connect to {}", context.name)]
            .into_iter()
            .chain(warning.map(str::to_owned));
        let label = label.collect::<Vec<_>>().join(", ");
        let used = used_at.map_or_else(
            || "Not used yet".to_owned(),
            |time| format::ago(time, Timestamp::now()),
        );
        let default = context.is_current.then_some("default in the terminal");
        let protected = is_protected.then_some("Protected");
        let details = [
            default,
            Some(server.as_str()),
            Some(&sign_in),
            protected,
            Some(&used),
        ];
        let details: Vec<&str> = details.into_iter().flatten().collect();
        Button::new(("context", index.0 * 10_000 + index.1))
            .ghost()
            .accessibility_label(label)
            .accessibility_description(details.join(", "))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_3()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .child(div().flex_none().w_1().h_6().rounded_full().bg(color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_size(BODY)
                                    .child(
                                        div().truncate().font_medium().child(context.name.clone()),
                                    )
                                    .when_some(default, |this, default| {
                                        let mut note =
                                            button_caption(default, cx).min_w_0().truncate();
                                        // The name is more important than the note, so the note shrinks first.
                                        note.style().flex_shrink = Some(NOTE_SHRINK);
                                        this.child(note)
                                    })
                                    .when_some(warning, |this, warning| {
                                        this.child(no_verification_mark(cx))
                                            .child(button_caption(warning, cx))
                                    }),
                            )
                            .child(
                                button_code(server, cx)
                                    .truncate()
                                    .text_size(CAPTION)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(button_caption(sign_in, cx).w_48().flex_none())
                    .child(h_flex().w_24().flex_none().gap_1().when_some(
                        protected,
                        |this, protected| {
                            this.child(
                                Icon::new(IconName::Lock)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(button_caption(protected, cx))
                        },
                    ))
                    .child(button_caption(used, cx).w_24().flex_none().text_right()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(context.clone(), window, cx);
            }))
    }

    fn render_groups(&self, cx: &mut ViewContext<Self>) -> Vec<AnyElement> {
        let groups = self.groups(cx);
        let has_several = groups.len() > 1;
        let mut elements = Vec::new();
        for (position, (group, contexts)) in groups.into_iter().enumerate() {
            let files: Vec<String> = group.files.iter().map(|file| format::path(file)).collect();
            let is_added = position > 0;
            if has_several {
                let added = group.files.clone();
                elements.push(
                    h_flex()
                        .id(("files", position))
                        .h_8()
                        .mt_3()
                        .px_3()
                        .gap_2()
                        .child(caption(files.join(", "), cx).flex_1().min_w_0().truncate())
                        .when(is_added, |this| {
                            this.child(
                                icon_button(
                                    ("remove-file", position),
                                    IconName::X,
                                    "Remove the file from Wheelhouse",
                                )
                                .xsmall()
                                .on_click(move |_, _, cx| {
                                    Settings::update(cx, |values| {
                                        values.files.retain(|file| !added.contains(file));
                                    });
                                }),
                            )
                        })
                        .into_any_element(),
                );
            }
            match contexts {
                Ok(contexts) => {
                    elements.extend(contexts.into_iter().enumerate().map(|(index, context)| {
                        self.render_context((position, index), context, cx)
                            .into_any_element()
                    }))
                }
                Err(error) => {
                    let id = ("file-problem", position);
                    let icon = IconName::TriangleAlert;
                    let problem = alert(id, icon, AlertVariant::Error, plain(&error));
                    elements.push(problem.into_any_element());
                }
            }
        }
        elements
    }
}

impl Render for ContextsPage {
    fn render(&mut self, _: &mut Window, cx: &mut ViewContext<Self>) -> impl IntoElement {
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        let (is_reading, has_groups, has_contexts) = {
            let shell = shell.read(cx);
            let has_problem = shell.groups.iter().any(|group| group.contexts.is_err());
            (
                shell.is_reading,
                !shell.groups.is_empty(),
                has_problem || shell.known_contexts().next().is_some(),
            )
        };
        if is_reading && !has_groups {
            return reading("Reading the kubeconfig files…", cx).into_any_element();
        }
        let add = |id: &'static str| {
            let shell = self.shell.clone();
            Button::new(id)
                .small()
                .icon(Icon::new(IconName::Plus))
                .label("Add a kubeconfig file…")
                .on_click(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.choose_file(cx));
                })
        };
        if !has_contexts {
            return explained(
                IconName::ShipWheel,
                "No clusters yet",
                "Wheelhouse reads the files in KUBECONFIG, or ~/.kube/config if KUBECONFIG \
                     is not set. The files contain no context. Add the kubeconfig file of a \
                     cluster to start.",
            )
            .content(empty_actions(add("add-first-file").primary()))
            .into_any_element();
        }
        let title = "Contexts";
        let rows = self.render_groups(cx);
        let is_empty = rows.is_empty();
        let content = v_flex()
            .mx_auto()
            .w_full()
            .max_w(px(WIDTH))
            .px_4()
            .pt_10()
            .pb_8()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .pb_4()
                    .child(
                        div()
                            .id("contexts-title")
                            .role(Role::Heading)
                            .aria_label(title)
                            .flex_1()
                            .text_size(TITLE)
                            .font_semibold()
                            .child(title),
                    )
                    .child(
                        div()
                            .w(px(SEARCH_WIDTH))
                            .child(Input::new(&self.search).small()),
                    )
                    .child(add("add-file").outline()),
            )
            .children(rows)
            .when(is_empty, |this| {
                this.child(caption("No context matches the search", cx).px_3().py_4())
            });
        scroll_area("contexts", &self.scroll, |area| area.child(content)).into_any_element()
    }
}
