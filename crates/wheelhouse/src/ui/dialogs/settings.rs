//! The settings of the app.

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
        WindowExt as _,
        button::{Button, ButtonGroup, ButtonVariants as _},
        h_flex,
        switch::Switch,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use wheelhouse_core::Context as ClusterContext;

use super::protection;
use crate::{
    assets::IconName,
    format,
    settings::{CONTEXT_COLORS, LOG_LINES, METRICS_INTERVALS, Settings, Values},
    theme::{BODY, mark},
    ui::{
        Shell,
        elements::{caption, code, icon_button, scroll_area},
    },
};

const WIDTH: f32 = 640.;
/// The largest height of the content. The window has at least 640 pixels.
const HEIGHT: f32 = 480.;
/// The numbers of the choices for ⌥ in a shell.
const META: u32 = 0;
const SYMBOLS: u32 = 1;

struct SettingsView {
    shell: Entity<Shell>,
    scroll: ScrollHandle,
    _refresh: [Subscription; 2],
}

/// Shows the settings.
pub fn open(shell: &Entity<Shell>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| SettingsView {
        _refresh: [
            cx.observe(shell, |_, _, cx| cx.notify()),
            cx.observe_global::<Settings>(|_, cx| cx.notify()),
        ],
        scroll: ScrollHandle::new(),
        shell: shell.clone(),
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("Settings").w(px(WIDTH)).child(view.clone())
    });
}

/// Shows a setting with its explanation at the left and its control at the right.
fn row(
    title: &'static str,
    explanation: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .gap_6()
        .py_3()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_size(BODY).font_medium().child(title))
                .child(caption(explanation, cx)),
        )
        .child(div().flex_none().child(control))
}

/// Shows buttons for the values of a setting. One of them is active.
fn choice(
    id: &'static str,
    options: impl IntoIterator<Item = (u32, String)>,
    current: u32,
    change: fn(&mut Values, u32),
) -> impl IntoElement {
    let buttons = options.into_iter().map(|(value, label)| {
        Button::new((id, value))
            .small()
            .label(label)
            .selected(value == current)
            .on_click(move |_, _, cx: &mut App| {
                Settings::update(cx, |values| change(values, value));
            })
    });
    ButtonGroup::new(id).outline().children(buttons)
}

/// Shows the buttons that change the size of the text.
fn text_size(values: &Values) -> impl IntoElement + use<> {
    let step = |id: &'static str, sign: &'static str, name: &'static str, is_larger: bool| {
        let mut next = values.clone();
        next.change_text_size(is_larger);
        Button::new(id)
            .outline()
            .small()
            .label(sign)
            .accessibility_label(name)
            .disabled(next == *values)
            .on_click(move |_, _, cx: &mut App| {
                Settings::update(cx, |values| values.change_text_size(is_larger));
            })
    };
    h_flex()
        .gap_2()
        .child(step("smaller-text", "\u{2212}", "Smaller text", false))
        .child(
            div()
                .w_10()
                .text_center()
                .text_size(BODY)
                .child(format!("{}%", values.text_percent())),
        )
        .child(step("larger-text", "+", "Larger text", true))
        .child(
            Button::new("reset-text")
                .ghost()
                .small()
                .label("Reset")
                .disabled(values.text_size == Values::default().text_size)
                .on_click(|_, _, cx| Settings::update(cx, Values::reset_text_size)),
        )
}

/// Shows the title of a group of settings.
fn group(title: &'static str) -> impl IntoElement {
    div()
        .id(title)
        .role(Role::Heading)
        .pt_5()
        .pb_2()
        .text_size(BODY)
        .font_semibold()
        .child(title)
}

impl SettingsView {
    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let files = Settings::get(cx).files.clone();
        let shell = self.shell.clone();
        v_flex()
            .gap_1()
            .child(caption(
                "Wheelhouse reads the files in KUBECONFIG, or ~/.kube/config if KUBECONFIG is \
                 not set. Wheelhouse never changes the files.",
                cx,
            ))
            .children(files.into_iter().enumerate().map(|(index, file)| {
                h_flex()
                    .h_8()
                    .gap_2()
                    .text_size(BODY)
                    .child(code(format::path(&file), cx).flex_1().min_w_0().truncate())
                    .child(
                        icon_button(
                            ("remove-added-file", index),
                            IconName::X,
                            "Remove the file from Wheelhouse",
                        )
                        .on_click(move |_, _, cx| {
                            Settings::update(cx, |values| {
                                values.files.retain(|known| *known != file);
                            });
                        }),
                    )
            }))
            .child(
                h_flex().pt_1().child(
                    Button::new("add-settings-file")
                        .outline()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label("Add a kubeconfig file…")
                        .on_click(move |_, _, cx| {
                            shell.update(cx, |shell, cx| shell.choose_file(cx));
                        }),
                ),
            )
    }

    /// Shows the color and the protection of a context.
    fn render_context(index: usize, context: &ClusterContext, cx: &App) -> AnyElement {
        let values = Settings::get(cx);
        let id = context.id();
        let current = values.color(&id);
        let is_protected = values.is_protected(context);
        let name = SharedString::from(context.name.clone());
        let ring = cx.theme().foreground;
        let colors = (0..CONTEXT_COLORS).map(|number| {
            let id = id.clone();
            let is_current = number == current;
            div()
                .id((
                    "color",
                    index * usize::from(CONTEXT_COLORS) + usize::from(number),
                ))
                .role(Role::RadioButton)
                .aria_label(format!("Color {} of {name}", number + 1))
                .aria_toggled(is_current.into())
                .focusable()
                .tab_stop(true)
                .flex()
                .items_center()
                .justify_center()
                .size_6()
                .rounded_full()
                .border_2()
                .border_color(ring.opacity(0.))
                .when(is_current, |this| this.border_color(ring))
                .hover(|this| this.border_color(ring.opacity(0.4)))
                .focus_visible(|this| this.border_color(ring.opacity(0.7)))
                .child(
                    div()
                        .size_3p5()
                        .rounded_full()
                        .bg(mark(usize::from(number), cx)),
                )
                .on_click(move |_, _, cx| {
                    Settings::update(cx, |values| values.context(&id).color = Some(number));
                })
        });
        let changed = context.clone();
        h_flex()
            .h_10()
            .gap_4()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(BODY)
                    .child(name.clone()),
            )
            .child(h_flex().flex_none().children(colors))
            .child(
                Switch::new(("protected", index))
                    .checked(is_protected)
                    .label("Protected")
                    .accessibility_label(format!("Protect {name}"))
                    // Only the name of the context ends its protection.
                    .on_change(move |is_on, window, cx| {
                        if *is_on {
                            Settings::update(cx, |values| {
                                values.context(&changed.id()).is_protected = Some(true);
                            });
                        } else {
                            protection::remove(&changed, window, cx);
                        }
                    }),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let values = Settings::get(cx).clone();
        let contexts: Vec<ClusterContext> = self.shell.read(cx).known_contexts().cloned().collect();
        let files = self.render_files(cx).into_any_element();
        let intervals = METRICS_INTERVALS.map(|seconds| {
            let label = match seconds {
                0..60 => format!("{seconds} s"),
                _ => format!("{} min", seconds / 60),
            };
            (seconds, label)
        });
        let lines = LOG_LINES.map(|lines| {
            let label = format::digits(lines as usize);
            (lines, label)
        });
        let content = v_flex()
            .pr_4()
            .child(row(
                "Text size",
                "The keys are \u{2318}+, \u{2318}\u{2212}, and \u{2318}0.",
                text_size(&values),
                cx,
            ))
            .child(row(
                "Lines of a log",
                "Wheelhouse keeps the latest lines in memory, up to 64 MiB for each log.",
                choice("log-lines", lines, values.log_lines, |values, lines| {
                    values.log_lines = lines;
                }),
                cx,
            ))
            .child(row(
                "CPU and memory",
                "The time between two measurements.",
                choice(
                    "metrics-interval",
                    intervals,
                    values.metrics_interval,
                    |values, seconds| values.metrics_interval = seconds,
                ),
                cx,
            ))
            .child(row(
                "Option key in the shell",
                "Meta sends commands to the shell. \
                 Symbols types the characters of your keyboard layout.",
                choice(
                    "option-key",
                    [(META, "Meta".to_owned()), (SYMBOLS, "Symbols".to_owned())],
                    if values.option_types_symbols {
                        SYMBOLS
                    } else {
                        META
                    },
                    |values, option| values.option_types_symbols = option == SYMBOLS,
                ),
                cx,
            ))
            .child(group("Kubeconfig files"))
            .child(files)
            .when(!contexts.is_empty(), |this| {
                this.child(group("Contexts"))
                    .child(
                        caption(
                            "Wheelhouse refuses all changes of a protected context \
                             until you allow them for 15 min.",
                            cx,
                        )
                        .pb_2(),
                    )
                    .children(
                        contexts
                            .iter()
                            .enumerate()
                            .map(|(index, context)| Self::render_context(index, context, cx)),
                    )
            });
        div()
            .h(px(HEIGHT))
            .child(scroll_area("settings", &self.scroll, |area| {
                area.child(content)
            }))
    }
}
