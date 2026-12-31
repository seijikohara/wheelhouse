//! The colors and the text sizes.
//!
//! The file `theme.json` contains the colors of the components. This module adds
//! the lamp, the colors of the contexts, and the colors of the pods in a log.

use gpui_kit::{
    App, Global, Hsla, Pixels, Rems, WindowAppearance,
    component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeSet},
    px, rems, rgb,
};
use std::{rc::Rc, sync::Arc};
use wheelhouse_insight::{Health, Severity};

use crate::settings::CONTEXT_COLORS;

/// The text size of titles.
pub const TITLE: Rems = rems(1.3125);
/// The text size of lists and controls.
pub const BODY: Rems = rems(0.8125);
/// The text size of secondary information.
pub const CAPTION: Rems = rems(0.71875);

/// The size of one rem at the original text size.
const BASE_SIZE: f32 = 16.;

/// Returns a width that grows with the text. `pixels` applies to the original size.
pub fn text_width(pixels: f32) -> Rems {
    rems(pixels / BASE_SIZE)
}

/// The height of the title bar. Its controls need more space than a title.
pub const TITLE_BAR_HEIGHT: Pixels = px(48.);

const THEMES: &str = include_str!("../assets/theme.json");
/// The lamp of the icon. Only shapes have this color, because a text would not be
/// readable on a light surface.
const LAMP: u32 = 0xFFB547;
const LIGHT_LAMP: u32 = 0xC47600;
/// The colors that tell contexts and pods apart. The name always stands beside the
/// color.
const LIGHT_MARKS: [u32; MARK_COUNT] = [0x1A6A7E, 0x66568F, 0x2F6195, 0x3E6B2A, 0x96457A, 0x87551F];
const DARK_MARKS: [u32; MARK_COUNT] = [0x62B9CC, 0xBBAFE0, 0x8FB6E2, 0x9DC58A, 0xE09CC8, 0xD9AE7C];
/// The 16 colors of a terminal. The number 0 is the color behind a text in many
/// programs, so it has less contrast.
const LIGHT_ANSI: [u32; 16] = [
    0x1F2933, 0xB3261E, 0x2E6B2E, 0x7A5600, 0x2459A8, 0x86399B, 0x1A6A7E, 0x55626F, 0x66727F,
    0xC02B22, 0x35753A, 0x855D00, 0x2F66BB, 0x9546AB, 0x1D7288, 0x333F4B,
];
const DARK_ANSI: [u32; 16] = [
    0x3B4753, 0xFF8A80, 0x8FCB8B, 0xF0C060, 0x8AB4F8, 0xD8A0E8, 0x62B9CC, 0xC5CED6, 0x8C99A6,
    0xFFA79F, 0xA9DDA5, 0xFFD480, 0xA9C8FF, 0xE7BDF2, 0x8AD3E2, 0xF2F5F7,
];
const MARK_COUNT: usize = CONTEXT_COLORS as usize;

/// The themes of the light and the dark appearance.
struct Themes {
    light: Rc<ThemeConfig>,
    dark: Rc<ThemeConfig>,
}

impl Global for Themes {}

/// Installs the colors, and follows the appearance of macOS.
///
/// Call the function once, after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let (light, dark) = load();
    cx.set_global(Themes {
        light: Rc::new(light),
        dark: Rc::new(dark),
    });
    apply(cx.window_appearance(), cx);
}

/// Changes the colors to an appearance.
pub fn apply(appearance: WindowAppearance, cx: &mut App) {
    let themes = cx.global::<Themes>();
    let (light, dark) = (themes.light.clone(), themes.dark.clone());
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Theme::change(appearance, None, cx);
    Theme::update(cx, |theme| {
        // The default colors of the editor belong to another background.
        let mut colors = (*theme.highlight_theme).clone();
        colors.style.editor_background = Some(theme.background);
        colors.style.editor_gutter_background = Some(theme.background);
        colors.style.editor_active_line = Some(theme.list_hover);
        colors.style.editor_line_number = Some(theme.muted_foreground);
        theme.highlight_theme = Arc::new(colors);
    });
}

fn load() -> (ThemeConfig, ThemeConfig) {
    let set: ThemeSet = serde_json::from_str(THEMES).expect("the embedded themes are valid");
    let find = |mode| {
        set.themes
            .iter()
            .find(|theme| theme.mode == mode)
            .expect("the file contains both themes")
            .clone()
    };
    (find(ThemeMode::Light), find(ThemeMode::Dark))
}

/// Returns the color of the shapes that need attention.
pub fn lamp(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        LAMP
    } else {
        LIGHT_LAMP
    })
    .into()
}

/// Returns a color that tells a context or a pod from the others.
pub fn mark(number: usize, cx: &App) -> Hsla {
    let marks = if cx.theme().is_dark() {
        DARK_MARKS
    } else {
        LIGHT_MARKS
    };
    rgb(marks[number % MARK_COUNT]).into()
}

/// Returns the 16 colors of a terminal.
pub fn ansi(cx: &App) -> [Hsla; 16] {
    let colors = if cx.theme().is_dark() {
        DARK_ANSI
    } else {
        LIGHT_ANSI
    };
    colors.map(|color| rgb(color).into())
}

/// Returns the color of a state. A good state has no color, so the others are easy
/// to find. The text always names the state.
pub fn health_color(health: Health, cx: &App) -> Hsla {
    let theme = cx.theme();
    match health {
        Health::Good | Health::Off | Health::Unknown => theme.muted_foreground,
        Health::Pending => theme.yellow,
        Health::Bad => theme.red,
    }
}

/// Returns the color of a problem.
pub fn severity_color(severity: Severity, cx: &App) -> Hsla {
    match severity {
        Severity::Warning => cx.theme().yellow,
        Severity::Critical => cx.theme().red,
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Rgba, TestAppContext};

    use super::*;

    /// The contrast that WCAG 2.2 requires for text.
    const TEXT: f32 = 4.5;

    fn luminance(color: Hsla) -> f32 {
        let Rgba { r, g, b, .. } = color.into();
        let linear = |value: f32| {
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.212_6 * linear(r) + 0.715_2 * linear(g) + 0.072_2 * linear(b)
    }

    fn contrast(first: Hsla, second: Hsla) -> f32 {
        let (first, second) = (luminance(first), luminance(second));
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    /// Returns the color that a person sees for a translucent color on a surface.
    fn composite(color: Hsla, surface: Hsla) -> Hsla {
        surface.blend(color)
    }

    #[gpui_kit::test]
    fn every_color_is_readable(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                apply(appearance, cx);
                let theme = cx.theme();
                let surfaces = [
                    theme.background,
                    theme.sidebar,
                    theme.list_hover,
                    composite(theme.list_active, theme.background),
                ];
                let texts = [
                    theme.foreground,
                    theme.muted_foreground,
                    theme.link,
                    theme.red,
                    theme.green,
                    theme.yellow,
                    theme.description_list_label_foreground,
                ];
                for surface in surfaces {
                    for text in texts {
                        let contrast = contrast(text, surface);
                        assert!(
                            contrast >= TEXT,
                            "{appearance:?}: {text} on {surface} has {contrast:.2}"
                        );
                    }
                }
                // The sidebar of GPUI Kit shows the names of its groups with less opacity.
                let heading = composite(theme.sidebar_foreground.opacity(0.7), theme.sidebar);
                assert!(contrast(heading, theme.sidebar) >= TEXT, "{appearance:?}");
                // An alert shows its text on a light tint of the same color.
                for text in [theme.warning, theme.danger] {
                    let tint = composite(text.opacity(0.09), theme.background);
                    assert!(contrast(text, tint) >= TEXT, "{appearance:?}: {text}");
                }
                assert!(contrast(theme.primary_foreground, theme.primary) >= TEXT);
                assert!(contrast(theme.danger_foreground, theme.danger) >= TEXT);
                for number in 0..MARK_COUNT {
                    assert!(contrast(mark(number, cx), theme.background) >= TEXT);
                    assert!(contrast(mark(number, cx), theme.sidebar) >= TEXT);
                }
                for color in &ansi(cx)[1..] {
                    assert!(contrast(*color, theme.background) >= TEXT, "{color}");
                }
                // A shape needs less contrast than a text.
                const SHAPE: f32 = 3.0;
                assert!(contrast(lamp(cx), theme.background) >= SHAPE);
            }
        });
    }
}
