//! The history of the use of processors and memory.

use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, PathBuilder, Role,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, canvas,
    component::{ActiveTheme as _, v_flex},
    div, fill, point, px, size,
};
use wheelhouse_core::{Amounts, Error, Object};

use super::{DetailsPanel, overview::section};
use crate::{
    format,
    model::usage::{Graph, graph},
    ui::elements::{Fact, button_caption, fact, facts, plain},
};

const HEIGHT: f32 = 32.;
const LINE: f32 = 1.5;
/// The radius of the point at the latest value.
const POINT: f32 = 3.;
/// The strength of the color below the line.
const AREA: f32 = 0.12;

impl DetailsPanel {
    /// Shows the use of a pod or a node since the app measures it, or the reason why there
    /// are no measurements.
    pub(super) fn render_history(&self, object: &Object, cx: &App) -> Option<AnyElement> {
        let usage = self.model.read(cx).usage();
        let (measured, problem) = if object.kind() == "Node" {
            (&usage.nodes, &usage.node_problem)
        } else {
            (&usage.pods, &usage.pod_problem)
        };
        // The history can end before the latest measurements, such as for a stopped pod.
        let latest = if measured.contains_key(object.key()) {
            "now"
        } else {
            "last"
        };
        let history = usage.history(object.key(), object.created_at());
        // A pod that does not run has no measurements.
        if history.is_empty() && problem.is_none() {
            return None;
        }
        let row = |id: &'static str,
                   name: &'static str,
                   read: fn(&Amounts) -> Option<u64>,
                   print: fn(u64) -> String| {
            let graph = graph(&history, read)?;
            Some(render_graph(id, name, graph, latest, print, cx))
        };
        let rows: Vec<Fact> = [
            row("cpu-history", "CPU", |used| used.cpu_millis, format::cpu),
            row(
                "memory-history",
                "Memory",
                |used| used.memory_bytes,
                format::bytes,
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        let note = problem.as_ref().map(problem_text).or_else(|| {
            let is_first = rows.is_empty();
            is_first.then(|| "The graphs start with the second measurement.".to_owned())
        });
        let note = note.map(|text| {
            div()
                .id("usage-note")
                .test_support()
                .role(Role::Note)
                .aria_label(text.clone())
                .child(button_caption(text, cx))
        });
        let graphs = (!rows.is_empty()).then(|| facts(rows));
        let content = v_flex().gap_3().children(graphs).children(note);
        Some(section("CPU and memory", content).into_any_element())
    }
}

fn problem_text(error: &Error) -> String {
    format!("{}.", plain(error).trim_end_matches('.'))
}

/// Draws an amount over the time, and describes it in words. `latest` names the time of the
/// last value.
///
/// The charts of the components place the values at equal distances, so they cannot show
/// a gap between two measurements.
fn render_graph(
    id: &'static str,
    name: &'static str,
    graph: Graph,
    latest: &'static str,
    print: fn(u64) -> String,
    cx: &App,
) -> Fact {
    let text = format!(
        "{} {latest}, {} to {} in {}",
        print(graph.latest),
        print(graph.lowest),
        print(graph.highest),
        format::duration(graph.duration),
    );
    let theme = cx.theme();
    let (color, border) = (theme.primary, theme.border);
    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            // The line and the last point stay inside the bounds.
            let inner = bounds.inset(px(POINT));
            let bottom = inner.bottom();
            let place = |(time, amount): (f32, f32)| {
                point(
                    inner.left() + inner.size.width * time,
                    bottom - inner.size.height * amount,
                )
            };
            let baseline = gpui_kit::Bounds::new(
                point(bounds.left(), bottom),
                size(bounds.size.width, px(1.)),
            );
            window.paint_quad(fill(baseline, border));
            for line in &graph.lines {
                let points: Vec<_> = line.iter().copied().map(place).collect();
                let [first, .., last] = *points else {
                    // A single value between two gaps.
                    continue;
                };
                let mut area = PathBuilder::fill();
                area.move_to(point(first.x, bottom));
                let mut stroke = PathBuilder::stroke(px(LINE));
                stroke.move_to(first);
                for point in &points {
                    area.line_to(*point);
                    stroke.line_to(*point);
                }
                area.line_to(point(last.x, bottom));
                area.close();
                for (path, color) in [(area, color.opacity(AREA)), (stroke, color)] {
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            }
            if let Some(latest) = graph.lines.last().and_then(|line| line.last()) {
                let corner = place(*latest) - point(px(POINT), px(POINT));
                let square = gpui_kit::Bounds::new(corner, size(px(2. * POINT), px(2. * POINT)));
                window.paint_quad(fill(square, color).corner_radii(px(POINT)));
            }
        },
    );
    let content = v_flex()
        .id(id)
        .test_support()
        .role(Role::Image)
        .aria_label(name)
        .aria_description(text.clone())
        .gap_1()
        .child(drawing.w_full().h(px(HEIGHT)))
        .child(button_caption(text, cx));
    fact(name, content)
}
