//! The settings of the app.

use std::path::PathBuf;

use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Rems, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, base,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        label::Label,
        radio::RadioGroup,
        setting::{SettingGroup, SettingItem, SettingPage, Settings as Pages, SettingsState},
        switch::Switch,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rems, text,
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
        elements::{code, icon_button},
    },
};

const WIDTH: f32 = 860.;
/// The height of the pages. The window has at least 640 pixels.
const HEIGHT: f32 = 480.;
/// The width of the list with the pages. The width follows the size of the text.
const PAGE_LIST_WIDTH: Rems = rems(11.5);

struct SettingsView {
    shell: Entity<Shell>,
    pages: Entity<SettingsState>,
    _refresh: [Subscription; 2],
}

/// Shows the settings.
pub fn open(shell: &Entity<Shell>, window: &mut Window, cx: &mut App) {
    let pages = cx.new(|cx| SettingsState::new(window, cx));
    let view = cx.new(|cx| SettingsView {
        _refresh: [
            cx.observe(shell, |_, _, cx| cx.notify()),
            cx.observe_global::<Settings>(|_, cx| cx.notify()),
        ],
        shell: shell.clone(),
        pages: pages.clone(),
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Settings")
            .w(px(WIDTH))
            // The Return key in the search must not close the dialog.
            .on_ok(|_, _, _| false)
            .child(view.clone())
    });
    // The dialog takes the focus when it appears for the first time.
    window.defer(cx, move |window, cx| {
        pages.focus_handle(cx).focus(window, cx);
    });
}

/// Returns a page without the button that resets its settings.
fn page(title: &'static str, icon: IconName) -> SettingPage {
    SettingPage::new(title)
        .icon(Icon::new(icon))
        .resettable(false)
}

/// Returns a setting with a control on the right, or below the texts in a narrow dialog.
///
/// VoiceOver does not read the description of [`SettingItem::new`]. The function shows the
/// same layout with a node for each text.
fn setting<E: IntoElement>(
    title: impl Into<SharedString>,
    explanation: impl Into<SharedString>,
    control: impl Fn() -> E + 'static,
) -> SettingItem {
    let (title, explanation) = (title.into(), explanation.into());
    let words = [title.clone(), explanation.clone()];
    SettingItem::render(move |options, _, cx| {
        let is_narrow = options.layout() == Axis::Vertical;
        let texts = v_flex()
            .map(|this| {
                if is_narrow {
                    this.w_full()
                } else {
                    this.flex_1().max_w_3_5()
                }
            })
            .child(Label::new(title.clone()).text_sm())
            .child(
                div()
                    .size_full()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(text!(explanation.clone())),
            );
        div()
            .w_full()
            .map(|this| {
                if is_narrow {
                    this.v_flex()
                } else {
                    this.h_flex().justify_between()
                }
            })
            .gap_3()
            .child(texts)
            .child(div().id("field").child(control()))
    })
    // The search of the settings compares the words.
    .keywords(words)
}

/// Returns a setting with a fixed list of values.
fn choice<T: Copy + PartialEq + 'static>(
    title: &'static str,
    explanation: &str,
    options: Vec<(T, String)>,
    current: T,
    set: fn(&mut Values, T),
) -> SettingItem {
    let position = options.iter().position(|(value, _)| *value == current);
    // The group ignores a click on the selected choice, so it never selects a choice for
    // an unknown value.
    let explanation = match position {
        Some(_) => explanation.to_owned(),
        None => format!("{explanation} The present value is none of the choices."),
    };
    let control = move || {
        let values: Vec<T> = options.iter().map(|(value, _)| *value).collect();
        let labels = options.iter().map(|(_, label)| label.clone());
        RadioGroup::horizontal(title)
            .children(labels)
            .selected_index(position)
            .on_change(move |index, _, cx| {
                if let Some(value) = values.get(*index) {
                    Settings::update(cx, |settings| set(settings, *value));
                }
            })
    };
    setting(title, explanation, control).id(title)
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
                .child(text!(format!("{}%", values.text_percent()))),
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

/// Returns the settings that belong to no connection.
fn general_page(values: &Values) -> SettingPage {
    let size = values.clone();
    let text_size = setting(
        "Text size",
        "The keys are \u{2318}+, \u{2318}\u{2212}, and \u{2318}0.",
        move || text_size(&size),
    );
    let intervals = METRICS_INTERVALS.map(|seconds| {
        let label = match seconds {
            0..60 => format!("{seconds} s"),
            _ => format!("{} min", seconds / 60),
        };
        (seconds, label)
    });
    let lines = LOG_LINES.map(|lines| (lines, format::digits(lines as usize)));
    let option_key = [(false, "Meta"), (true, "Symbols")];
    let group = SettingGroup::new()
        .item(text_size)
        .item(choice(
            "CPU and memory",
            "The time between two measurements.",
            intervals.to_vec(),
            values.metrics_interval,
            |values, seconds| values.metrics_interval = seconds,
        ))
        .item(choice(
            "Latest lines of a log",
            "Up to 64 MiB of memory for each log.",
            lines.to_vec(),
            values.log_lines,
            |values, lines| values.log_lines = lines,
        ))
        .item(choice(
            "Option key in the shell",
            "Meta sends commands to the shell. \
             Symbols types the characters of your keyboard layout.",
            option_key
                .map(|(value, label)| (value, label.to_owned()))
                .to_vec(),
            values.option_types_symbols,
            |values, types_symbols| values.option_types_symbols = types_symbols,
        ));
    page("General", IconName::SlidersHorizontal).group(group)
}

/// Returns a line with a kubeconfig file that the user added.
fn file_item(index: usize, file: PathBuf) -> SettingItem {
    let name = format::path(&file);
    let label = name.clone();
    SettingItem::render(move |_, _, cx| {
        let file = file.clone();
        let remove = icon_button(
            ("remove-added-file", index),
            IconName::X,
            format!("Remove {label} from Wheelhouse"),
        )
        .on_click(move |_, _, cx| {
            Settings::update(cx, |values| values.files.retain(|known| *known != file));
        });
        h_flex()
            .gap_2()
            .text_size(BODY)
            .child(code(label.clone(), cx).flex_1().min_w_0().truncate())
            .child(remove)
    })
    .keywords([name])
}

/// Returns the color and the protection of a context.
fn context_item(index: usize, context: ClusterContext) -> SettingItem {
    let name = SharedString::from(context.name.clone());
    let keywords = [name.clone(), "color".into(), "protected".into()];
    SettingItem::render(move |_, _, cx| {
        let is_protected = Settings::get(cx).is_protected(&context);
        let changed = context.clone();
        let label = "Protected";
        let protection = Switch::new(("protected", index))
            .checked(is_protected)
            .label(label)
            .accessibility_label(format!("{label}: {name}"))
            // Only the name of the context ends its protection.
            .on_change(move |is_on, window, cx| {
                if *is_on {
                    Settings::update(cx, |values| {
                        values.context(&changed.id()).is_protected = Some(true);
                    });
                } else {
                    protection::remove(&changed, window, cx);
                }
            });
        h_flex()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(BODY)
                    .child(text!(name.clone())),
            )
            .child(colors(index, &context, cx))
            .child(protection)
    })
    .keywords(keywords)
}

/// Shows the colors of a context. The component of the library has no place for a color, so
/// its base supplies the keys and the roles.
fn colors(index: usize, context: &ClusterContext, cx: &App) -> impl IntoElement + use<> {
    let id = context.id();
    let current = Settings::get(cx).color(&id);
    let ring = cx.theme().foreground;
    let choices = (0..CONTEXT_COLORS).map(|number| {
        let id = id.clone();
        let is_current = number == current;
        let position = usize::from(number);
        let set = usize::from(CONTEXT_COLORS);
        base::Radio::new(("color", index * set + position))
            .checked(is_current)
            .set_position(position + 1, set)
            .accessibility_label(format!("Color {} of {}", number + 1, context.name))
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
            .child(div().size_3p5().rounded_full().bg(mark(position, cx)))
            .on_change(move |_, _, _, cx| {
                Settings::update(cx, |values| values.context(&id).color = Some(number));
            })
    });
    base::RadioGroup::new(("colors", index))
        .axis(Axis::Horizontal)
        .aria_label(format!("Color of {}", context.name))
        .flex()
        .flex_none()
        .children(choices)
}

impl SettingsView {
    /// Returns the kubeconfig files and the settings of the contexts.
    fn connections_page(&self, cx: &App) -> SettingPage {
        let shell = self.shell.clone();
        let add = SettingItem::render(move |_, _, _| {
            let shell = shell.clone();
            h_flex().child(
                Button::new("add-settings-file")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Plus))
                    .label("Add a kubeconfig file\u{2026}")
                    .on_click(move |_, _, cx| {
                        shell.update(cx, |shell, cx| shell.choose_file(cx));
                    }),
            )
        });
        let files = Settings::get(cx).files.clone().into_iter().enumerate();
        let files = SettingGroup::new()
            .title("Kubeconfig files")
            .description(
                "Wheelhouse reads the files in KUBECONFIG, or ~/.kube/config if KUBECONFIG is \
                 not set. Wheelhouse never changes the files.",
            )
            .items(files.map(|(index, file)| file_item(index, file)))
            .item(add.keywords(["add a kubeconfig file"]));
        let contexts: Vec<ClusterContext> = self.shell.read(cx).known_contexts().cloned().collect();
        let contexts = (!contexts.is_empty()).then(|| {
            let items = contexts.into_iter().enumerate();
            SettingGroup::new()
                .title("Contexts")
                .description(
                    "Wheelhouse refuses all changes of a protected context until you allow them \
                     for 15 min.",
                )
                .items(items.map(|(index, context)| context_item(index, context)))
        });
        page("Connections", IconName::Plug)
            .group(files)
            .groups(contexts)
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .h(px(HEIGHT))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(
                Pages::new("settings")
                    .state(&self.pages)
                    .sidebar_width(PAGE_LIST_WIDTH.to_pixels(window.rem_size()))
                    .page(general_page(Settings::get(cx)))
                    .page(self.connections_page(cx)),
            )
    }
}
