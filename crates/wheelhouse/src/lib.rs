//! The Wheelhouse user interface.
#![allow(
    missing_docs,
    missing_debug_implementations,
    reason = "the library exists only for the app and its tests"
)]

pub mod actions;
pub mod assets;
pub mod engine;
pub mod format;
pub mod model;
pub mod quit;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod theme;
pub mod ui;

use std::sync::Arc;

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Entity, Pixels, QuitMode, Result, Size,
    TaskExt as _, TitlebarOptions, Window, WindowBounds, WindowOptions, component::TitleBar, point,
    px, size,
};
use wheelhouse_macos::WindowFrame;

use crate::{assets::Assets, engine::Terminal, quit::QuitQuestion, settings::Settings, ui::Shell};

const WINDOW_SIZE: Size<Pixels> = size(px(1_440.), px(900.));
pub const MIN_WINDOW_SIZE: Size<Pixels> = size(px(1_080.), px(640.));
/// The distance of the window buttons from the corner. The buttons are in the
/// middle of the title bar.
const WINDOW_BUTTONS: (f32, f32) = (16., 17.);

/// Runs the app until the user closes its window.
///
/// A second start shows the window of the first one. The app connects to no cluster
/// before the user asks for it.
pub fn run() {
    if wheelhouse_macos::show_earlier_instance() {
        return;
    }
    let app = gpui_kit::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::Explicit);
    let question = QuitQuestion::default();
    question.install();
    app.on_reopen({
        let question = question.clone();
        move |_| question.start_again()
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        wheelhouse_terminal::init(cx);
        theme::init(cx);
        Settings::load(cx);
        actions::init(cx);
        let window = gpui_kit::open_window(window_options(cx), cx, |window, cx| {
            cx.new(|cx| Shell::new(Arc::new(Terminal::new()), window, cx))
        });
        cx.spawn(async move |cx| {
            let (window, shell) = window.await?;
            cx.update(|cx| question.follow(window, &shell, cx));
            show(window, &shell, cx)
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// Shows the window at its previous position, and saves all later positions.
fn show(window: AnyWindowHandle, shell: &Entity<Shell>, cx: &mut AsyncApp) -> Result<()> {
    let frame = window.update(cx, |_, window, _| WindowFrame::new(window))?;
    if let Some(frame) = frame {
        let minimum = (
            f64::from(MIN_WINDOW_SIZE.width),
            f64::from(MIN_WINDOW_SIZE.height),
        );
        frame.restore(minimum);
        frame.show();
    }
    window.update(cx, |_, window, cx| {
        shell.update(cx, |_, cx| {
            cx.observe_window_bounds(window, |_, window, _| save_frame(window))
                .detach();
        });
    })
}

/// A window in full-screen mode has no position, so the last frame stays saved.
fn save_frame(window: &Window) {
    if !window.is_fullscreen()
        && let Some(frame) = WindowFrame::new(window)
    {
        frame.save();
    }
}

fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, WINDOW_SIZE, cx)),
        // The window appears after it has the position of the previous start.
        show: false,
        window_min_size: Some(MIN_WINDOW_SIZE),
        titlebar: Some(TitlebarOptions {
            title: Some("Wheelhouse".into()),
            traffic_light_position: Some(point(px(WINDOW_BUTTONS.0), px(WINDOW_BUTTONS.1))),
            ..TitleBar::title_bar_options()
        }),
        ..TitleBar::window_options()
    }
}
