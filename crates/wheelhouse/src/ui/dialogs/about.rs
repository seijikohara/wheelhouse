//! The information about the app.

use gpui_kit::{
    App, ParentElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, button::Button, h_flex,
        v_flex,
    },
    div, px, text,
};

use crate::{
    actions::{OpenWebsite, dispatch},
    assets::IconName,
    theme::{BODY, CAPTION, TITLE},
};

const WIDTH: f32 = 400.;
/// The bundle script sets both values. A development build has none.
const VERSION: Option<&str> = option_env!("WHEELHOUSE_VERSION");
const BUILD: Option<&str> = option_env!("WHEELHOUSE_BUILD");

/// Shows the version, the website, and the license of the app.
pub fn open(window: &mut Window, cx: &mut App) {
    let build = BUILD.filter(|build| !build.is_empty());
    let version = match (VERSION.filter(|version| !version.is_empty()), build) {
        (Some(version), Some(build)) => format!("Version {version} ({build})"),
        (Some(version), None) => format!("Version {version}"),
        (None, _) => format!("Version {} (development)", env!("CARGO_PKG_VERSION")),
    };
    window.open_dialog(cx, move |dialog, _, cx| {
        let muted = cx.theme().muted_foreground;
        dialog.w(px(WIDTH)).child(
            v_flex()
                .gap_3()
                .text_size(BODY)
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(TITLE)
                                .font_semibold()
                                .child(text!("Wheelhouse")),
                        )
                        .child(div().text_color(muted).child(text!(version.clone()))),
                )
                .child(text!(
                    "A Kubernetes manager that explains problems in plain words."
                ))
                .child(
                    h_flex().child(
                        Button::new("website")
                            .outline()
                            .small()
                            .icon(IconName::ExternalLink)
                            .label("Wheelhouse on GitHub")
                            .on_click(dispatch(OpenWebsite)),
                    ),
                )
                .child(
                    div()
                        .text_size(CAPTION)
                        .text_color(muted)
                        .child(text!(concat!("License: ", env!("CARGO_PKG_LICENSE")))),
                ),
        )
    });
}
