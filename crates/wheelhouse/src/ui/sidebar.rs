//! The types of the visible cluster.

use std::collections::BTreeMap;

use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex,
        menu::{ContextMenuExt as _, PopupMenuItem},
        tooltip::Tooltip,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use wheelhouse_core::{ResourceType, Section};

use super::elements::{caption, quiet_icon, scroll_area};
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterModel, Destination, KindId,
        kinds::{plural, section_name},
    },
    settings::Settings,
    theme::{BODY, CAPTION, lamp},
};

/// The width of the sidebar.
pub const WIDTH: Pixels = px(220.);
const ROW_HEIGHT: f32 = 28.;
const SECTIONS: [Section; 7] = [
    Section::Workloads,
    Section::Network,
    Section::Config,
    Section::Storage,
    Section::Access,
    Section::Cluster,
    Section::Custom,
];

/// The page that the window shows for a cluster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Attention,
    Kind(ResourceType),
    Releases,
    Comparison,
}

pub struct Sidebar {
    model: Entity<ClusterModel>,
    place: Place,
    /// The sections and the API groups that the user changed from their first state.
    toggled: BTreeMap<String, bool>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _refresh: Subscription,
}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Sidebar {
    pub fn new(model: Entity<ClusterModel>, cx: &mut Context<Self>) -> Self {
        Self {
            _refresh: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            place: Place::default(),
            toggled: BTreeMap::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    /// Marks the page that the window shows.
    pub fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        self.place = place;
        cx.notify();
    }

    fn is_open(&self, key: &str) -> bool {
        // The types of extensions can be numerous.
        let is_open = !key.starts_with("custom/");
        self.toggled.get(key).copied().unwrap_or(is_open)
    }

    fn row(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: impl Into<SharedString>,
        is_selected: bool,
        cx: &App,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = cx.theme();
        let label = label.into();
        let hover = theme.sidebar_accent.opacity(0.5);
        h_flex()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_selected(is_selected)
            .focusable()
            .tab_stop(true)
            .h(px(ROW_HEIGHT))
            .mx_2()
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .text_size(BODY)
            .hover(|this| this.bg(hover))
            .focus_visible(|this| this.bg(hover))
            .when(is_selected, |this| {
                this.bg(theme.sidebar_accent).font_medium()
            })
    }

    fn go(&self, destination: Destination, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.show(destination, cx));
    }

    fn render_attention(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.model.read(cx).insight().findings().count();
        let is_selected = self.place == Place::Attention;
        self.row("attention", "Needs attention", is_selected, cx)
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(if count > 0 {
                        lamp(cx)
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
            .child(div().flex_1().child("Needs attention"))
            .when(count > 0, |this| {
                this.child(
                    div()
                        .px_1p5()
                        .rounded_sm()
                        .bg(lamp(cx).opacity(0.22))
                        .text_size(CAPTION)
                        .child(format::digits(count)),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| this.go(Destination::Attention, cx)))
    }

    fn render_kind(
        &self,
        prefix: &'static str,
        resource: &ResourceType,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = KindId::of(resource);
        let model = self.model.read(cx);
        let refusal = model.refusal(&id);
        let count = model.count(&id).filter(|_| refusal.is_none());
        let is_selected = self.place == Place::Kind(resource.clone());
        let label = plural(resource);
        let key = id.key();
        let is_pinned = Settings::get(cx).pinned.contains(&key);
        let destination = Destination::Kind(resource.clone());
        let muted = cx.theme().muted_foreground;
        self.row(
            SharedString::from(format!("{prefix}-{key}")),
            label.clone(),
            is_selected,
            cx,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(refusal.is_some(), |this| {
                    this.text_color(muted.opacity(0.7))
                })
                .child(label),
        )
        .when(refusal.is_some(), |this| {
            this.child(
                Icon::new(IconName::Ban)
                    .xsmall()
                    .text_color(muted.opacity(0.7)),
            )
        })
        .children(count.map(|count| caption(format::digits(count), cx)))
        .on_click(cx.listener(move |this, _, _, cx| this.go(destination.clone(), cx)))
        .when_some(refusal, |this, refusal| {
            this.tooltip(move |window, cx| Tooltip::new(refusal.clone()).build(window, cx))
        })
        .context_menu(move |menu, _, _| {
            let key = key.clone();
            let label = if is_pinned {
                "Remove from the top"
            } else {
                "Keep at the top"
            };
            menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                Settings::update(cx, |values| {
                    if is_pinned {
                        values.pinned.retain(|pinned| *pinned != key);
                    } else {
                        values.pinned.push(key.clone());
                    }
                });
            }))
        })
        .into_any_element()
    }

    /// Shows the first line of a section that the user can close.
    fn render_heading(
        &self,
        key: String,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.is_open(&key);
        self.row(
            SharedString::from(format!("section-{key}")),
            label.clone(),
            false,
            cx,
        )
        .aria_expanded(is_open)
        .mt_2()
        .gap_1()
        .child(caption(label, cx).font_medium().min_w_0().truncate())
        .child(
            quiet_icon(
                if is_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                cx,
            )
            .xsmall(),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggled.insert(key.clone(), !is_open);
            cx.notify();
        }))
        .into_any_element()
    }

    fn render_section(&self, section: Section, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let resources: Vec<ResourceType> = self
            .model
            .read(cx)
            .resources()
            .iter()
            .filter(|resource| resource.section == section)
            .map(|resource| resource.resource.clone())
            .collect();
        if resources.is_empty() {
            return Vec::new();
        }
        let name = section_name(section);
        let mut elements = vec![self.render_heading(name.to_owned(), name.into(), cx)];
        if !self.is_open(name) {
            return elements;
        }
        if section != Section::Custom {
            elements.extend(
                resources
                    .iter()
                    .map(|resource| self.render_kind("kind", resource, cx)),
            );
            return elements;
        }
        for group in resources.chunk_by(|first, second| first.group == second.group) {
            let key = format!("custom/{}", group[0].group);
            let is_open = self.is_open(&key);
            elements.push(self.render_heading(key, group[0].group.clone().into(), cx));
            if is_open {
                elements.extend(
                    group
                        .iter()
                        .map(|resource| self.render_kind("kind", resource, cx)),
                );
            }
        }
        elements
    }

    fn render_pinned(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pinned = Settings::get(cx).pinned.clone();
        let model = self.model.read(cx);
        let resources: Vec<ResourceType> = pinned
            .iter()
            .filter_map(|key| {
                let (group, kind) = key.split_once('/')?;
                Some(model.resource(&KindId::new(group, kind))?.resource.clone())
            })
            .collect();
        resources
            .iter()
            .map(|resource| self.render_kind("pinned", resource, cx))
            .collect()
    }

    /// Shows the pages that belong to no type.
    fn render_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let releases = self
            .row(
                "releases",
                "Helm releases",
                self.place == Place::Releases,
                cx,
            )
            .child(quiet_icon(IconName::Package, cx))
            .child("Helm releases")
            .on_click(cx.listener(|this, _, _, cx| this.go(Destination::Releases, cx)));
        let comparison = self
            .row("comparison", "Compare", self.place == Place::Comparison, cx)
            .child(quiet_icon(IconName::Columns2, cx))
            .child("Compare")
            .on_click(cx.listener(|this, _, _, cx| {
                this.go(Destination::Comparison(None), cx);
            }));
        v_flex().gap_px().child(releases).child(comparison)
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = v_flex()
            .py_2()
            .gap_px()
            .child(self.render_attention(cx))
            .child(self.render_tools(cx))
            .children(self.render_pinned(cx))
            .children(
                SECTIONS
                    .into_iter()
                    .flat_map(|section| self.render_section(section, cx))
                    .collect::<Vec<_>>(),
            );
        let version = self.model.read(cx).version().map(|version| {
            caption(format!("Kubernetes {}", version.version), cx)
                .flex_none()
                .px_4()
                .py_2()
        });
        let theme = cx.theme();
        v_flex()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Types")
            .track_focus(&self.focus)
            .flex_none()
            .w(WIDTH)
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(scroll_area("types", &self.scroll, |area| {
                        area.child(content)
                    })),
            )
            .children(version)
    }
}
