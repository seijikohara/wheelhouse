//! The types of the visible cluster.

use std::{collections::BTreeMap, rc::Rc};

use gpui_kit::{
    App, ClickEvent, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Collapsible, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::PopupMenuItem,
        sidebar::{self as kit, SidebarGroup, SidebarItem, SidebarMenu, SidebarMenuItem},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px, transparent_black,
};
use wheelhouse_core::{ResourceType, Section};

use super::elements::{Described as _, button_caption, caption, count_tag, open_state, quiet_icon};
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterModel, Destination, KindId,
        kinds::{plural, section_name},
    },
    settings::Settings,
    theme::{BODY, lamp},
};

/// The width of the sidebar.
pub const WIDTH: Pixels = px(220.);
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

/// The handler of a heading.
type Toggle = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A part of the sidebar.
#[derive(Clone)]
enum Part {
    /// The pages that belong to no section.
    Pages(Box<SidebarMenu>),
    Section(Heading, SidebarGroup<SidebarMenu>),
}

/// The first line of a section. A click opens or closes the section.
#[derive(Clone)]
struct Heading {
    key: String,
    label: SharedString,
    is_open: bool,
    toggle: Toggle,
}

impl Collapsible for Part {
    fn is_collapsed(&self) -> bool {
        match self {
            Self::Pages(menu) => menu.is_collapsed(),
            Self::Section(_, group) => group.is_collapsed(),
        }
    }

    fn collapsed(self, collapsed: bool) -> Self {
        match self {
            Self::Pages(menu) => Self::Pages(Box::new(menu.collapsed(collapsed))),
            Self::Section(heading, group) => Self::Section(heading, group.collapsed(collapsed)),
        }
    }
}

impl SidebarItem for Part {
    fn render(
        self,
        _: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        // The position of a section changes when another one opens, so the names identify
        // the parts.
        let (heading, group) = match self {
            Self::Pages(menu) => return menu.render("pages", window, cx).into_any_element(),
            Self::Section(heading, group) => (heading, group),
        };
        let id = SharedString::from(format!("group-{}", heading.key));
        let toggle = heading.toggle;
        // The component `SidebarGroup` cannot close. The button behind its label covers the
        // complete line, so a click on the label also closes the section.
        let button = Button::new(SharedString::from(format!("section-{}", heading.key)))
            .ghost()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h_8()
            .aria_expanded(heading.is_open)
            .accessibility_label(heading.label)
            .accessibility_description(open_state(heading.is_open))
            .on_click(move |event, window, cx| toggle(event, window, cx));
        div()
            .relative()
            .child(button)
            .child(group.render(id, window, cx))
            .into_any_element()
    }
}

pub struct Sidebar {
    model: Entity<ClusterModel>,
    place: Place,
    /// The sections and the API groups that the user changed from their first state.
    toggled: BTreeMap<String, bool>,
    /// The page that the user selected in the sidebar, until the window shows it.
    selected: Option<Place>,
    /// Whether the user selected the page with a key, so the sidebar keeps the focus.
    keeps_focus: bool,
    /// The number of the pages that the window showed without the sidebar.
    visits: usize,
    _refresh: Subscription,
}

impl Sidebar {
    pub fn new(model: Entity<ClusterModel>, cx: &mut Context<Self>) -> Self {
        Self {
            _refresh: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            place: Place::default(),
            toggled: BTreeMap::new(),
            selected: None,
            keeps_focus: false,
            visits: 0,
        }
    }

    /// Marks the page that the window shows.
    pub fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.selected.take().as_ref() != Some(&place) {
            self.visits += 1;
        }
        self.place = place;
        cx.notify();
    }

    /// Returns whether the sidebar keeps the focus after the present change of the page.
    pub fn take_keeps_focus(&mut self) -> bool {
        std::mem::take(&mut self.keeps_focus)
    }

    fn is_open(&self, key: &str) -> bool {
        // The types of extensions can be numerous.
        let is_open = !key.starts_with("custom/");
        self.toggled.get(key).copied().unwrap_or(is_open)
    }

    /// Returns an item that shows a page.
    fn item(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        place: Place,
        cx: &Context<Self>,
    ) -> SidebarMenuItem {
        SidebarMenuItem::new(label)
            .id(id.into())
            .active(self.place == place)
            .text_size(BODY)
            // The item clips the ring of the focus around its edge. The border shows the
            // focus inside the edge.
            .border_1()
            .border_color(transparent_black())
            .on_click(cx.listener(move |this, event, _, cx| {
                this.selected = Some(place.clone());
                this.keeps_focus = matches!(event, ClickEvent::Keyboard(_));
                let destination = match place.clone() {
                    Place::Attention => Destination::Attention,
                    Place::Kind(resource) => Destination::Kind(resource),
                    Place::Releases => Destination::Releases,
                    Place::Comparison => Destination::Comparison(None),
                };
                this.model
                    .update(cx, |model, cx| model.show(destination, cx));
            }))
    }

    /// Returns the pages that belong to no type, and the types that the user keeps at the top.
    fn pages(&self, cx: &Context<Self>) -> SidebarMenu {
        let count = self.model.read(cx).insight().findings().count();
        let title = "Needs attention";
        let icon = Icon::new(IconName::TriangleAlert);
        let muted = cx.theme().muted_foreground;
        let attention = self.item("attention", title, Place::Attention, cx);
        let attention = if count > 0 {
            attention
                .icon(icon.small().text_color(lamp(cx)))
                .accessibility_label(format!("{title}, {}", format::count(count, "problem")))
                .suffix(move |_, cx| count_tag(count, cx))
        } else {
            attention.icon(icon.small().text_color(muted))
        };
        let releases = self
            .item("releases", "Helm releases", Place::Releases, cx)
            .icon(quiet_icon(IconName::Package, cx));
        let comparison = self
            .item("comparison", "Compare", Place::Comparison, cx)
            .icon(quiet_icon(IconName::Columns2, cx));
        let pinned = Settings::get(cx).pinned.iter().filter_map(|key| {
            let (group, kind) = key.split_once('/')?;
            let model = self.model.read(cx);
            let resource = &model.resource(&KindId::new(group, kind))?.resource;
            Some(self.kind("pinned", resource, cx))
        });
        SidebarMenu::new()
            .gap_px()
            .children([attention, releases, comparison])
            .children(pinned)
    }

    fn kind(
        &self,
        prefix: &'static str,
        resource: &ResourceType,
        cx: &Context<Self>,
    ) -> SidebarMenuItem {
        let id = KindId::of(resource);
        let model = self.model.read(cx);
        let refusal = model.refusal(&id);
        let count = model.count(&id).filter(|_| refusal.is_none());
        let label = plural(resource);
        let key = id.key();
        let is_pinned = Settings::get(cx).pinned.contains(&key);
        let name = match (&refusal, count) {
            (Some(refusal), _) => format!("{label}, {refusal}"),
            (None, Some(count)) => format!("{label}, {}", format::digits(count)),
            (None, None) => label.to_string(),
        };
        let place = Place::Kind(resource.clone());
        self.item(format!("{prefix}-{key}"), label, place, cx)
            .accessibility_label(name)
            .when_some(count, |this, count| {
                this.suffix(move |_, cx| button_caption(format::digits(count), cx))
            })
            .when_some(refusal, |this, refusal| {
                let muted = cx.theme().muted_foreground;
                this.text_color(muted).suffix(move |_, cx| {
                    let refusal = refusal.clone();
                    div()
                        .id("refusal")
                        .child(quiet_icon(IconName::Ban, cx).xsmall())
                        .tooltip(move |window, cx| Tooltip::new(refusal.clone()).build(window, cx))
                })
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
    }

    /// Returns a section that the user can close, with its types.
    fn group(
        &self,
        key: String,
        label: SharedString,
        resources: &[ResourceType],
        cx: &Context<Self>,
    ) -> Part {
        let is_open = self.is_open(&key);
        let icon = if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let menu = (is_open && !resources.is_empty()).then(|| {
            let kinds = resources.iter().map(|kind| self.kind("kind", kind, cx));
            SidebarMenu::new().gap_px().children(kinds)
        });
        let group = SidebarGroup::new(label.clone())
            .suffix(move |_, cx| quiet_icon(icon, cx).xsmall())
            .children(menu);
        let toggled = key.clone();
        let heading = Heading {
            key,
            label,
            is_open,
            toggle: Rc::new(cx.listener(move |this, _, _, cx| {
                this.toggled.insert(toggled.clone(), !is_open);
                cx.notify();
            })),
        };
        Part::Section(heading, group)
    }

    fn section(&self, section: Section, cx: &Context<Self>) -> Vec<Part> {
        let resources = self.model.read(cx).resources().iter();
        let resources: Vec<ResourceType> = resources
            .filter(|resource| resource.section == section)
            .map(|resource| resource.resource.clone())
            .collect();
        if resources.is_empty() {
            return Vec::new();
        }
        let name = section_name(section);
        if section != Section::Custom {
            return vec![self.group(name.to_owned(), name.into(), &resources, cx)];
        }
        let mut parts = vec![self.group(name.to_owned(), name.into(), &[], cx)];
        if self.is_open(name) {
            let groups = resources.chunk_by(|first, second| first.group == second.group);
            parts.extend(groups.map(|group| {
                let name = &group[0].group;
                self.group(format!("custom/{name}"), name.clone().into(), group, cx)
            }));
        }
        parts
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = SECTIONS
            .into_iter()
            .flat_map(|section| self.section(section, cx));
        let parts: Vec<Part> = std::iter::once(Part::Pages(Box::new(self.pages(cx))))
            .chain(sections)
            .collect();
        let version = self.model.read(cx).version();
        let version = version.map(|version| format!("Kubernetes {}", version.version));
        // The component returns the focus to the item that had the focus last. A new ID
        // removes the memory, so the Tab key leads to the open page.
        div()
            .id(("sidebar", self.visits))
            .role(Role::Navigation)
            .aria_label("Types")
            .flex_none()
            .h_full()
            .child(
                kit::Sidebar::new("types")
                    .w(WIDTH)
                    .collapsible(false)
                    .children(parts)
                    .when_some(version, |this, version| {
                        this.footer(caption(version, cx).px_2())
                    }),
            )
    }
}
