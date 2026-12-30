//! The controls above a log.

use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Styled as _, Window,
    component::{
        Disableable as _, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::Input,
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::{LogEvent, LogView, Period};
use crate::{
    assets::IconName,
    settings::Settings,
    ui::{
        elements::{caption, icon_button, quiet_icon},
        notices::{inform, warn},
    },
};

/// The smallest and the largest width of the search field.
const SEARCH_WIDTHS: (f32, f32) = (180., 360.);

impl LogView {
    pub(super) fn render_tools(
        &self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_searching = !self.needle.is_empty();
        let count = match self.position() {
            _ if !is_searching => None,
            Some(position) => Some(format!("{} of {}", position + 1, self.found.len())),
            None => Some("No match".to_owned()),
        };
        let search = Input::new(&self.search)
            .small()
            .aria_label("Search the log")
            .prefix(quiet_icon(IconName::Search, cx))
            .when_some(count, |this, count| this.suffix(caption(count, cx)));
        let steps = is_searching.then(|| {
            h_flex()
                .gap_0p5()
                .child(
                    icon_button("previous-match", IconName::ChevronUp, "Previous match")
                        .disabled(self.found.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                )
                .child(
                    icon_button("next-match", IconName::ChevronDown, "Next match")
                        .disabled(self.found.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
                )
                .child(
                    Button::new("filter-lines")
                        .ghost()
                        .small()
                        .label("Only matches")
                        .selected(self.is_filtered)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_filtered(!this.is_filtered, cx);
                        })),
                )
        });
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_1p5()
            .px_2()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w(px(SEARCH_WIDTHS.0))
                    .max_w(px(SEARCH_WIDTHS.1))
                    .child(search),
            )
            .children(steps)
            .child(self.render_period(cx))
            .when(self.containers.len() > 1, |this| {
                this.child(self.render_containers(cx))
            })
            .child(
                Button::new("previous-log")
                    .ghost()
                    .small()
                    .label("Before the last restart")
                    .selected(self.is_previous)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_previous(!this.is_previous, cx)),
                    ),
            )
            .child(self.render_more(cx))
            .when(!self.is_kept, |this| {
                this.child(
                    icon_button(
                        "keep-log",
                        IconName::PanelBottom,
                        "Keep the log at the bottom",
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(LogEvent::Keep))),
                )
            })
    }

    fn render_period(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, selected) = (cx.entity(), self.period);
        Button::new("log-period")
            .ghost()
            .small()
            .label(selected.name())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                Period::ALL.into_iter().fold(menu, |menu, period| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(period.name()).checked(period == selected);
                    menu.item(item.on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.set_period(period, cx));
                    }))
                })
            })
    }

    fn render_containers(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, selected) = (cx.entity(), self.container.clone());
        let name = |container: &Option<String>| {
            container
                .clone()
                .unwrap_or_else(|| "All containers".to_owned())
        };
        let containers: Vec<Option<String>> = std::iter::once(None)
            .chain(self.containers.iter().cloned().map(Some))
            .collect();
        Button::new("log-container")
            .ghost()
            .small()
            .label(name(&selected))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                containers.iter().fold(menu, |menu, container| {
                    let (view, container) = (view.clone(), container.clone());
                    let item = PopupMenuItem::new(name(&container)).checked(container == selected);
                    menu.item(item.on_click(move |_, _, cx| {
                        let container = container.clone();
                        view.update(cx, |view, cx| view.select(container, cx));
                    }))
                })
            })
    }

    fn render_more(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        icon_button("log-options", IconName::Ellipsis, "More").dropdown_menu(move |menu, _, cx| {
            let settings = Settings::get(cx);
            let (wraps, has_times) = (settings.wraps_logs, settings.shows_log_times);
            let view = view.clone();
            menu.item(
                PopupMenuItem::new("Wrap long lines")
                    .checked(wraps)
                    .on_click(move |_, _, cx| {
                        Settings::update(cx, |values| values.wraps_logs = !wraps);
                    }),
            )
            .item(
                PopupMenuItem::new("Show the times")
                    .checked(has_times)
                    .on_click(move |_, _, cx| {
                        Settings::update(cx, |values| values.shows_log_times = !has_times);
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Save the lines…")
                    .icon(IconName::Download)
                    .on_click(move |_, window, cx| {
                        view.update(cx, |view, cx| view.save(window, cx));
                    }),
            )
        })
    }

    /// Asks for a place, and saves the lines in the list.
    fn save(&self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = std::env::home_dir()
            .map(|home| home.join("Downloads"))
            .unwrap_or_else(|| PathBuf::from("/"));
        let name = format!("{}.log", self.object.name());
        let answer = cx.prompt_for_new_path(&folder, Some(&name));
        let text = self.text();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else {
                return;
            };
            let work =
                cx.background_spawn(async move { std::fs::write(&path, text).map(|()| path) });
            let result = work.await;
            // The window can be closed.
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(path) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    inform(format!("Saved {name}"), window, cx);
                }
                Err(error) => warn("The log is not saved", error.to_string(), window, cx),
            });
        })
        .detach();
    }
}
