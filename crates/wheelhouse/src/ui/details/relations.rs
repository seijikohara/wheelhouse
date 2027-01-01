//! The picture of the objects around an object.

use std::collections::HashMap;

use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, PathBuilder,
    Pixels, Point, Role, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, canvas,
    component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex},
    div, point,
    prelude::FluentBuilder as _,
    px, text,
};
use jiff::Timestamp;
use wheelhouse_insight::ObjectRef;

use crate::{
    assets::IconName,
    model::{
        ClusterModel, Destination, DetailTab, KindId,
        graph::{Graph, LAYER_LIMIT, Node, Row, graph},
    },
    theme::{BODY, CAPTION, lamp},
    ui::elements::{caption, explained, state_shape},
};

const NODE: (f32, f32) = (134., 48.);
const NODE_GAP: f32 = 13.;
/// The space for the lines between two layers.
const ROW_GAP: f32 = 34.;
const EDGE: f32 = 16.;

/// Returns the left top corner of a node.
fn position(row: usize, column: usize) -> Point<Pixels> {
    point(
        px(column as f32 * (NODE.0 + NODE_GAP)),
        px(row as f32 * (NODE.1 + ROW_GAP)),
    )
}

/// Shows the objects around `center`. A click opens an object.
pub fn render(center: &ObjectRef, model: &Entity<ClusterModel>, cx: &App) -> AnyElement {
    let cluster = model.read(cx);
    let relations = cluster.insight().relations().clone();
    let has_relations = relations
        .iter()
        .any(|relation| relation.from == *center || relation.to == *center);
    if !has_relations {
        let is_complete = cluster.insight().is_ready()
            && cluster.interruption().is_none()
            && cluster.unreadable_kinds().is_empty();
        let (title, explanation) = if is_complete {
            (
                "No relations",
                "No other object in the selected namespaces refers to this one.",
            )
        } else {
            (
                "No known relations",
                "Wheelhouse cannot read all objects at the moment, so a relation can be missing.",
            )
        };
        return explained(IconName::Waypoints, title, explanation).into_any_element();
    }
    let graph = graph(center, &relations);
    let height = position(graph.rows.len(), 0).y - px(ROW_GAP);
    let width = LAYER_LIMIT as f32 * (NODE.0 + NODE_GAP) - NODE_GAP;
    div()
        .p(px(EDGE))
        .child(
            div()
                .relative()
                .w(px(width))
                .h(height)
                .child(render_lines(&graph, cx))
                .children(
                    graph
                        .rows
                        .iter()
                        .enumerate()
                        .map(|(index, row)| render_row(index, row, center, model, cx)),
                ),
        )
        .into_any_element()
}

/// Draws a curve from each object to the one that it leads to.
fn render_lines(graph: &Graph, cx: &App) -> impl IntoElement {
    let mut places: HashMap<&ObjectRef, (Point<Pixels>, bool)> = HashMap::new();
    for (row, layer) in graph.rows.iter().enumerate() {
        for (column, node) in layer.nodes.iter().enumerate() {
            places.insert(&node.object, (position(row, column), node.is_missing));
        }
    }
    let curves: Vec<_> = graph
        .lines
        .iter()
        .filter_map(|(from, to)| {
            let ((from, _), (to, is_missing)) = (places.get(from)?, places.get(to)?);
            // A reference can also lead up, or stay in the layer.
            let (top, bottom) = if from.y <= to.y {
                (from, to)
            } else {
                (to, from)
            };
            let start = *top + point(px(NODE.0 / 2.), px(NODE.1));
            let end = *bottom + point(px(NODE.0 / 2.), px(0.));
            Some((start, end, *is_missing))
        })
        .collect();
    let (color, broken) = (cx.theme().muted_foreground.opacity(0.45), lamp(cx));
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for (start, end, is_missing) in curves {
                let (start, end) = (bounds.origin + start, bounds.origin + end);
                let bend = px(ROW_GAP / 2.);
                let mut path = PathBuilder::stroke(px(if is_missing { 2. } else { 1. }));
                path.move_to(start);
                path.cubic_bezier_to(end, start + point(px(0.), bend), end - point(px(0.), bend));
                if let Ok(path) = path.build() {
                    window.paint_path(path, if is_missing { broken } else { color });
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

fn render_row(
    index: usize,
    row: &Row,
    center: &ObjectRef,
    model: &Entity<ClusterModel>,
    cx: &App,
) -> impl IntoElement {
    let place = position(index, row.nodes.len());
    let more = (row.hidden > 0).then(|| {
        v_flex()
            .id(("more", index))
            .absolute()
            .left(place.x)
            .top(place.y)
            .w(px(NODE.0))
            .h(px(NODE.1))
            .justify_center()
            .px_2p5()
            .child(caption(row.layer.name(), cx))
            .child(
                div()
                    .text_size(BODY)
                    .child(text!(format!("{} more", row.hidden))),
            )
    });
    let nodes = row.nodes.iter().enumerate();
    div()
        .children(more)
        .children(nodes.map(|(column, node)| render_node(index, column, node, center, model, cx)))
}

fn render_node(
    row: usize,
    column: usize,
    node: &Node,
    center: &ObjectRef,
    model: &Entity<ClusterModel>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let place = position(row, column);
    let is_center = node.object == *center;
    let cluster = model.read(cx);
    let object = cluster
        .resolve(&node.object)
        .filter(|_| !node.is_missing && !is_center);
    let summary = cluster.resolve(&node.object).and_then(|object| {
        let id = KindId::of(&object.resource);
        cluster.summary(&id, &object.key, Timestamp::now())
    });
    let border = match (node.is_missing, is_center) {
        (true, _) => lamp(cx),
        (false, true) => theme.primary,
        (false, false) => theme.border,
    };
    let kind = if node.is_missing {
        format!("No {}", node.object.kind)
    } else {
        node.object.kind.clone()
    };
    let name = format!("{kind} {}", node.object.name);
    let state = summary.as_ref().map(|summary| summary.text.clone());
    let (hover, active) = (theme.list_hover, theme.muted);
    // A `Button` has no place for the state in its border. A missing object is not a button.
    v_flex()
        .id(format!("node-{row}-{column}"))
        .test_support()
        .role(Role::Group)
        .aria_label(name.clone())
        .when_some(state, |this, state| this.aria_description(state))
        .absolute()
        .left(place.x)
        .top(place.y)
        .w(px(NODE.0))
        .h(px(NODE.1))
        .justify_center()
        .px_2p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(border)
        .bg(theme.background)
        .child(
            h_flex()
                .gap_1()
                .text_size(CAPTION)
                .text_color(theme.muted_foreground)
                .child(div().flex_1().min_w_0().truncate().child(kind))
                .children(summary.map(|summary| state_shape(summary.health, cx))),
        )
        .child(
            div()
                .truncate()
                .text_size(BODY)
                .when(is_center, |this| this.font_semibold())
                .child(node.object.name.clone()),
        )
        .when_some(object, |this, object| {
            let model = model.clone();
            this.role(Role::Button)
                .aria_label(format!("Open {name}"))
                .focusable()
                .tab_stop(true)
                .hover(|this| this.bg(hover))
                .active(|this| this.bg(active))
                .focus_visible(|this| this.bg(hover))
                .on_click(move |_, _, cx| {
                    let place = Destination::Object(object.clone(), DetailTab::Relations);
                    model.update(cx, |model, cx| model.show(place, cx));
                })
        })
}
