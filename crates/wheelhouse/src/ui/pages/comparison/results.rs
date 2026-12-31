//! The result of a comparison.

use gpui_kit::{
    AnyElement, App, Context, Div, IntoElement, ParentElement as _, Styled as _,
    component::{
        ActiveTheme as _, StyledExt as _, button::Button, collapsible::Collapsible, h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative,
};
use wheelhouse_core::{Error, ObjectRef};
use wheelhouse_insight::{Difference, Side};

use super::{ComparisonPage, Report, State};
use crate::{
    assets::IconName,
    format,
    model::{
        comparison::{different_lines, side_text},
        kinds::plural,
    },
    theme::{BODY, CAPTION},
    ui::{
        details::object_link,
        elements::{
            caption, disclosure, empty, empty_actions, explained, heading, plain, reading,
            scroll_area,
        },
    },
};

/// The number of names in a part. A search for a name finds the others.
const MOST_NAMES: usize = 500;
/// The number of lines of one value.
const MOST_LINES: usize = 40;
/// The width of the column with the fields, as a part of the width.
const FIELD_COLUMN: f32 = 0.34;
/// The space on the left of the fields, so that they start below the name.
const INDENT: f32 = 28.;

/// Returns the row of a table with a field and its two values.
fn row(field: impl IntoElement, left: impl IntoElement, right: impl IntoElement) -> Div {
    let value = |content: AnyElement| div().flex_1().min_w_0().child(content);
    // A `Table` cannot contain objects that open and close below one header.
    h_flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(relative(FIELD_COLUMN))
                .min_w_0()
                .child(field),
        )
        .child(value(left.into_any_element()))
        .child(value(right.into_any_element()))
}

/// Shows the value of one side.
fn side(side: &Side, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let quiet = |text: &'static str| div().text_color(theme.muted_foreground).child(text);
    let Some(text) = side_text(side) else {
        return quiet("Not set").into_any_element();
    };
    if *side == Side::Hidden {
        return quiet("Hidden value").into_any_element();
    }
    let more = text.lines().count().saturating_sub(MOST_LINES);
    let text = text.lines().take(MOST_LINES).collect::<Vec<_>>().join("\n");
    v_flex()
        .child(
            div()
                .font_family(theme.mono_font_family.clone())
                .child(text),
        )
        .when(more > 0, |this| {
            this.child(caption(format!("{more} more lines"), cx))
        })
        .into_any_element()
}

/// Shows the different lines of a long text over both columns.
fn lines(lines: &[String], cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (removed, added) = (theme.red.opacity(0.12), theme.green.opacity(0.14));
    let more = lines.len().saturating_sub(MOST_LINES);
    v_flex()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .font_family(theme.mono_font_family.clone())
        .children(lines.iter().take(MOST_LINES).map(|line| {
            div()
                .px_2()
                .min_h_4()
                .when(line.starts_with('-'), |this| this.bg(removed))
                .when(line.starts_with('+'), |this| this.bg(added))
                .child(line.clone())
        }))
        .when(more > 0, |this| {
            this.child(caption(format!("{more} more lines"), cx).px_2())
        })
        .into_any_element()
}

fn field(difference: &Difference, cx: &App) -> Div {
    let path = difference.path.to_string();
    // A long path must not break within a name.
    let parts = path
        .split_inclusive('.')
        .map(|part| div().child(part.to_owned()));
    let path = h_flex()
        .flex_wrap()
        .font_family(cx.theme().mono_font_family.clone())
        .children(parts);
    match different_lines(difference) {
        Some(text) => h_flex()
            .items_start()
            .gap_3()
            .child(div().flex_none().w(relative(FIELD_COLUMN)).child(path))
            .child(div().flex_1().min_w_0().child(lines(&text, cx))),
        None => row(
            path,
            side(&difference.left, cx),
            side(&difference.right, cx),
        ),
    }
}

impl ComparisonPage {
    pub(super) fn render_results(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.state {
            State::New => explained(
                IconName::Columns2,
                "Compare two places",
                "Select two contexts or two namespaces. The app compares the objects with \
                 the same name, and changes nothing.",
            )
            .into_any_element(),
            State::Working(_) => {
                reading("Reading the objects of both places…", cx).into_any_element()
            }
            State::Failed(place, error) => {
                let title = match error {
                    Error::Forbidden(_) => format!("You cannot read the objects in {place}"),
                    _ => format!("Cannot read the objects in {place}"),
                };
                let page = explained(IconName::Ban, title, plain(error));
                // The same attempt cannot succeed without a new selection.
                let page = if matches!(error, Error::ServerChanged { .. }) {
                    page
                } else {
                    page.content(empty_actions(
                        Button::new("retry-comparison")
                            .outline()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, window, cx| this.compare(window, cx))),
                    ))
                };
                page.into_any_element()
            }
            State::Ready(report) if report.comparison.is_empty() => {
                let names = plural(&report.resource);
                empty(IconName::Box, format!("No {names} in either place")).into_any_element()
            }
            State::Ready(report) => {
                let content = self.render_report(report, cx);
                scroll_area("comparison-results", &self.scroll, |area| {
                    area.child(content)
                })
                .into_any_element()
            }
        }
    }

    fn render_report(&self, report: &Report, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let comparison = &report.comparison;
        let [left, right] = &report.places;
        let names = plural(&report.resource);
        let summary = [
            (comparison.different.len(), "different".to_owned()),
            (comparison.only_left.len(), format!("only in {left}")),
            (comparison.only_right.len(), format!("only in {right}")),
            (comparison.equal, "equal".to_owned()),
        ];
        let summary: Vec<String> = summary
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, text)| format!("{} {text}", format::digits(count)))
            .collect();
        let only = |index: usize, names: &[String], cx: &App| {
            (!names.is_empty()).then(|| self.render_names(report, index, names, cx))
        };
        v_flex()
            .p_4()
            .gap_6()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(BODY)
                            .font_medium()
                            .child(format!("{names}: {}", summary.join(" · "))),
                    )
                    .child(caption(
                        "The comparison leaves out the values that each cluster sets, such as the \
                         state, the times, and the addresses.",
                        cx,
                    )),
            )
            .children((!comparison.different.is_empty()).then(|| self.render_different(report, cx)))
            .children(only(0, &comparison.only_left, cx))
            .children(only(1, &comparison.only_right, cx))
    }

    fn render_different(
        &self,
        report: &Report,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let [left, right] = report.places.clone();
        let color = cx.theme().muted_foreground;
        let objects = report.comparison.different.iter().take(MOST_NAMES);
        let objects: Vec<_> = objects
            .enumerate()
            .map(|(index, (name, differences))| {
                let is_open = self.open.contains(name);
                let name = name.clone();
                let title = h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(div().min_w_0().truncate().font_medium().child(name.clone()))
                    .child(caption(format::count(differences.len(), "field"), cx).flex_none());
                // A closed part draws no fields.
                let shown = if is_open { differences.as_slice() } else { &[] };
                Collapsible::new()
                    .open(is_open)
                    .child(
                        disclosure(("different", index), is_open, name.clone(), title, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.open.remove(&name) {
                                    this.open.insert(name.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .content(
                        v_flex()
                            .pl(px(INDENT))
                            .pb_3()
                            .text_size(CAPTION)
                            .line_height(relative(1.5))
                            .children(shown.iter().map(|difference| {
                                field(difference, cx)
                                    .py_1p5()
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                            })),
                    )
            })
            .collect();
        let more = report.comparison.different.len().saturating_sub(MOST_NAMES);
        v_flex()
            .gap_1()
            .child(heading("Different"))
            .child(
                row("Field", left, right)
                    .pl(px(INDENT))
                    .py_1()
                    .text_size(CAPTION)
                    .text_color(color),
            )
            .children(objects)
            .children(more_names(more, cx))
    }

    /// Shows the objects that only one place has.
    fn render_names(
        &self,
        report: &Report,
        index: usize,
        names: &[String],
        cx: &App,
    ) -> impl IntoElement + use<> {
        let (id, namespace) = &report.origins[index];
        // The details show only objects of the present context.
        let is_here = id == self.model.read(cx).id();
        let part = ["only-left", "only-right"][index];
        let more = names.len().saturating_sub(MOST_NAMES);
        let names = names.iter().take(MOST_NAMES).enumerate();
        let names = names.map(|(position, name)| {
            let object = is_here.then(|| {
                let namespace = namespace.as_deref();
                ObjectRef::new(report.resource.clone(), namespace, name)
            });
            object_link((part, position), object, name.clone(), &self.model, cx)
        });
        v_flex()
            .gap_1()
            .child(heading(format!("Only in {}", report.places[index])))
            .children(names)
            .children(more_names(more, cx))
    }
}

fn more_names(count: usize, cx: &App) -> Option<Div> {
    (count > 0).then(|| {
        caption(
            format!(
                "{} more. Type a name to compare one object.",
                format::digits(count)
            ),
            cx,
        )
    })
}
