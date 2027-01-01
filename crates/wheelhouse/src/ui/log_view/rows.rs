//! The lines of a log.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, Context, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledText, TestSupportExt as _, Window, combine_highlights,
    component::{
        ActiveTheme as _,
        menu::{ContextMenuExt as _, PopupMenuItem},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative, rems, rgb, text,
};
use wheelhouse_core::LogSource;

use super::LogView;
use crate::{
    assets::IconName,
    format,
    model::log::{Color, Level, Line, Look, matches},
    settings::Settings,
    theme::{CAPTION, ansi, mark},
    ui::elements::{copy, open_state},
};

/// The width of a letter of the font for code in rem, at the size of a caption.
const LETTER: f32 = 0.435;
/// The strength of a dim text.
const DIM: f32 = 0.75;
/// The size of the mark of a pod in pixels.
const MARK: f32 = 6.;

/// Returns the names that tell the sources apart, such as the end of a pod name.
pub(super) fn short_names(sources: &[Arc<LogSource>]) -> Vec<SharedString> {
    let Some(first) = sources.first() else {
        return Vec::new();
    };
    let has_pods = sources.iter().any(|source| source.pod != first.pod);
    let has_containers = sources
        .iter()
        .any(|source| source.container != first.container);
    sources
        .iter()
        .map(|source| {
            let pod = source.pod.rsplit('-').next().unwrap_or(&source.pod);
            match (has_pods, has_containers) {
                (false, false) => String::new(),
                (true, false) => pod.to_owned(),
                (false, true) => source.container.clone(),
                (true, true) => format!("{pod} {}", source.container),
            }
            .into()
        })
        .collect()
}

fn style(look: Look, cx: &App) -> HighlightStyle {
    let color = match look.color {
        // Black is not readable in the dark appearance.
        Some(Color::Named(0)) => Some(ansi(cx)[8]),
        Some(Color::Named(number)) => ansi(cx).get(usize::from(number)).copied(),
        Some(Color::Rgb(color)) => Some(rgb(color).into()),
        None => None,
    };
    let color = if look.is_dim {
        Some(color.unwrap_or(cx.theme().foreground).opacity(DIM))
    } else {
        color
    };
    HighlightStyle {
        color,
        font_weight: look.is_bold.then_some(FontWeight::BOLD),
        ..HighlightStyle::default()
    }
}

impl LogView {
    /// Returns the text of a line with its colors and with the matches of the search.
    fn styled(&self, line: &Line, is_current: bool, cx: &App) -> StyledText {
        let theme = cx.theme();
        let strength = if is_current { 0.6 } else { 0.28 };
        let mark = HighlightStyle {
            background_color: Some(theme.yellow.opacity(strength)),
            ..HighlightStyle::default()
        };
        let looks = line
            .looks
            .iter()
            .map(|(range, look)| (range.clone(), style(*look, cx)));
        let found = matches(&line.text, &self.needle);
        let found = found.into_iter().map(|range| (range, mark));
        let highlights: Vec<_> = combine_highlights(looks, found).collect();
        StyledText::new(line.text.to_string()).with_highlights(highlights)
    }

    pub(super) fn render_line(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let number = self.shown.get(index).copied();
        let Some((number, line)) =
            number.and_then(|number| Some((number, self.buffer.line(number)?)))
        else {
            return div().into_any_element();
        };
        let (wraps, has_times) = {
            let settings = Settings::get(cx);
            (settings.wraps_logs, settings.shows_log_times)
        };
        let theme = cx.theme();
        let is_expanded = self.expanded.contains(&number);
        let is_current = self.current == Some(number);
        let expanded = is_expanded.then(|| line.expanded()).flatten();
        let names = short_names(self.buffer.sources());
        let width = names.iter().map(|name| name.chars().count()).max();
        let width = width.unwrap_or(0) as f32 * LETTER;
        let source = self.buffer.sources()[line.source].clone();
        let source_name = names[line.source].clone();
        let source_color = mark(line.source, cx);
        let (level, level_name) = match line.level {
            Level::Normal => (None, None),
            Level::Warning => (Some(theme.yellow), Some("Warning")),
            Level::Error => (Some(theme.red), Some("Error")),
        };
        let time = line.time.filter(|_| has_times).map(format::log_time);
        // A busy log draws often, so the texts for VoiceOver exist only while it runs.
        let description = window.is_a11y_active().then(|| {
            let parts = [
                Some(open_state(is_expanded)),
                level_name,
                Some(source_name.as_str()),
                time.as_deref(),
            ];
            let parts = parts.into_iter().flatten().filter(|part| !part.is_empty());
            parts.collect::<Vec<_>>().join(", ")
        });
        let text = self.styled(line, is_current, cx);
        let (hover, color) = (theme.list_hover, theme.muted_foreground);
        let copied = line.text.clone();
        let view = cx.entity();
        let time = time.map(|time| div().flex_none().text_color(color).child(time));
        let mark = (width > 0.).then(|| {
            div()
                .id("source")
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(color)
                .child(
                    div()
                        .size(px(MARK))
                        .rounded(theme.radius / 3.)
                        .bg(source_color),
                )
                .child(div().w(rems(width)).child(source_name))
                .tooltip(move |window, cx| {
                    Tooltip::new(format!("{} in {}", source.container, source.pod))
                        .build(window, cx)
                })
        });
        div()
            .id(("line", index))
            .test_support()
            .role(Role::ListItem)
            .aria_expanded(is_expanded)
            .when_some(description, |this, description| {
                this.aria_label(copied.to_string())
                    .aria_description(description)
            })
            .w_full()
            .flex()
            .items_start()
            .gap_2()
            .pr_4()
            .py(px(1.))
            .border_l_2()
            .border_color(level.unwrap_or(gpui_kit::transparent_black()))
            .pl_2()
            .font_family(theme.mono_font_family.clone())
            .text_size(CAPTION)
            .line_height(relative(1.55))
            .cursor_default()
            .hover(|this| this.bg(hover))
            .children(time)
            .children(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!wraps && !is_expanded, |this| this.truncate())
                    .child(text)
                    .children(expanded.map(|text| {
                        let lines = text.lines().enumerate().map(|(index, line)| {
                            // Each level of the JSON text has two spaces.
                            let depth = line.len() - line.trim_start().len();
                            div()
                                .pl(rems(depth as f32 * LETTER))
                                .child(text!(id = ("part", index), line.trim_start().to_owned()))
                        });
                        div()
                            .my_1()
                            .px_3()
                            .py_2()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .children(lines)
                    })),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx)))
            .context_menu(move |menu, _, _| {
                let (copied, view) = (copied.clone(), view.clone());
                menu.item(
                    PopupMenuItem::new("Copy the line")
                        .icon(IconName::Copy)
                        .on_click(move |_, window, cx| {
                            copy(copied.to_string(), "the line", window, cx);
                        }),
                )
                .item(PopupMenuItem::new("Copy all lines in the list").on_click(
                    move |_, window, cx| {
                        let text = view.read(cx).text();
                        copy(text, "the lines", window, cx);
                    },
                ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_contain_only_the_differences() {
        let source = |pod: &str, container: &str| {
            Arc::new(LogSource {
                pod: pod.to_owned(),
                container: container.to_owned(),
            })
        };
        assert_eq!(short_names(&[source("web-1-abc", "web")]), [""]);
        assert_eq!(
            short_names(&[source("web-1-abc", "web"), source("web-1-def", "web")]),
            ["abc", "def"]
        );
        assert_eq!(
            short_names(&[source("web-1-abc", "web"), source("web-1-abc", "proxy")]),
            ["web", "proxy"]
        );
    }
}
