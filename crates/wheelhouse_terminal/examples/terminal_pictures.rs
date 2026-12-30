//! Draws recorded output in the terminal view and saves the images.
//!
//! The example uses the headless renderer of GPUI, so it needs no permission to
//! record the screen. It starts no program.
//!
//! ```sh
//! cargo run --package wheelhouse_terminal --example terminal_pictures -- target/screenshots
//! ```
//!
//! A name after the folder renders only the scenes whose names contain it.

use std::{fs::File, io::BufWriter, path::Path, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    App, AppContext as _, Entity, Focusable as _, HeadlessAppContext, Hsla, InputEvent as _,
    Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Size, Window, WindowAppearance, WindowHandle, assets::Assets, base::Root,
    component::theme::Theme, point, px, rgb, size, test::TestInput,
};
use image::{
    DynamicImage, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use wheelhouse_terminal::{Style, Terminal, TextInput};

/// The size of a window with 100 columns and 30 rows.
const WINDOW: Size<Pixels> = size(px(800.), px(496.));
/// The time after which the terminal has its size and shows all output.
const SETTLE: Duration = Duration::from_millis(100);

/// Changes the window before the picture.
type Act = fn(&mut Scene<'_>) -> Result<()>;

/// The name, the output of the program, and the steps of each picture.
const SCENES: &[(&str, &[u8], Act)] = &[
    ("shell", include_bytes!("output/shell.ansi"), |_| Ok(())),
    ("htop", include_bytes!("output/htop.ansi"), |_| Ok(())),
    ("vim", include_bytes!("output/vim.ansi"), |_| Ok(())),
    ("japanese", include_bytes!("output/japanese.ansi"), |_| {
        Ok(())
    }),
    ("palette", include_bytes!("output/palette.ansi"), |_| Ok(())),
    ("selection", include_bytes!("output/shell.ansi"), |scene| {
        scene.drag(point(px(180.), px(60.)), point(px(300.), px(140.)))
    }),
    ("block", include_bytes!("output/japanese.ansi"), |scene| {
        scene.alt = true;
        scene.drag(point(px(120.), px(45.)), point(px(280.), px(130.)))
    }),
    (
        "composition",
        include_bytes!("output/japanese.ansi"),
        |scene| scene.compose("にほんごのへんかん", 5..9),
    ),
    ("link", include_bytes!("output/shell.ansi"), |scene| {
        scene.point_at(point(px(100.), px(288.)))
    }),
    ("history", include_bytes!("output/shell.ansi"), |scene| {
        scene.write("line of the history\r\n".repeat(60).as_bytes())?;
        scene.press("shift-pageup")
    }),
    ("ended", include_bytes!("output/shell.ansi"), |scene| {
        scene.update(|terminal, _, cx| {
            terminal.end("The shell ended with the code 137.".into(), cx);
        })
    }),
    ("inactive", include_bytes!("output/shell.ansi"), |scene| {
        let window = scene.window;
        scene
            .cx
            .update_window(window.into(), |_, window, cx| window.blur(cx))
    }),
];

/// A window with the terminal.
struct Scene<'a> {
    cx: &'a mut HeadlessAppContext,
    window: WindowHandle<Root>,
    terminal: Entity<Terminal>,
    alt: bool,
}

impl Scene<'_> {
    fn update(
        &mut self,
        act: impl FnOnce(&mut Terminal, &mut Window, &mut gpui_kit::Context<Terminal>),
    ) -> Result<()> {
        let terminal = self.terminal.clone();
        self.cx.update_window(self.window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            terminal.update(cx, |terminal, cx| act(terminal, window, cx));
        })?;
        self.cx.run_until_parked();
        self.cx.advance_clock(SETTLE);
        Ok(())
    }

    fn dispatch(&mut self, act: impl FnOnce(&mut Window, &mut App)) -> Result<()> {
        self.update(|_, _, _| {})?;
        self.cx
            .update_window(self.window.into(), |_, window, cx| act(window, cx))
    }

    fn write(&mut self, output: &[u8]) -> Result<()> {
        self.update(|terminal, _, cx| terminal.write(output, cx))
    }

    fn press(&mut self, key: &'static str) -> Result<()> {
        let key = Keystroke::parse(key)?;
        self.dispatch(|window, cx| {
            window.dispatch_keystroke(key, cx);
        })
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) -> Result<()> {
        let modifiers = Modifiers {
            alt: self.alt,
            ..Modifiers::default()
        };
        self.dispatch(|window, cx| {
            let press = MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers,
                click_count: 1,
                first_mouse: false,
            };
            window.dispatch_event(press.to_platform_input(), cx);
            let drag = MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers,
            };
            window.dispatch_event(drag.to_platform_input(), cx);
            let release = MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers,
                click_count: 1,
            };
            window.dispatch_event(release.to_platform_input(), cx);
        })
    }

    fn point_at(&mut self, position: Point<Pixels>) -> Result<()> {
        self.dispatch(|window, cx| {
            let event = MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::command(),
            };
            window.dispatch_event(event.to_platform_input(), cx);
        })
    }

    fn compose(&mut self, text: &str, selection: std::ops::Range<usize>) -> Result<()> {
        let input = TextInput(self.terminal.clone());
        self.dispatch(|window, cx| {
            TestInput::new(input, window).compose_text(None, text, Some(selection), cx);
        })
    }
}

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let folder = arguments.next().context("Pass the folder for the images")?;
    std::fs::create_dir_all(&folder)?;
    let names: Vec<String> = arguments.collect();
    let mut count = 0;
    for (name, output, act) in SCENES {
        if !names.is_empty() && !names.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        for (suffix, appearance) in [
            ("light", WindowAppearance::Light),
            ("dark", WindowAppearance::Dark),
        ] {
            let name = format!("terminal-{name}-{suffix}");
            let image = render(output, appearance, *act)
                .with_context(|| format!("Failed to render {name}"))?;
            save(Path::new(&folder), &name, image)?;
            count += 1;
        }
    }
    ensure!(count > 0, "No scene has this name");
    Ok(())
}

/// Opens the window, performs the steps, and returns the image.
fn render(output: &[u8], appearance: WindowAppearance, act: Act) -> Result<RgbaImage> {
    let text_system = gpui_kit::platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), || {
        gpui_kit::platform::current_headless_renderer()
    });
    cx.update(|cx| {
        gpui_kit::init(cx);
        wheelhouse_terminal::init(cx);
        Theme::change(appearance, None, cx);
        cx.set_reduce_motion(true);
    });
    let mut terminal = None;
    let window = cx.open_window(WINDOW, |window, cx| {
        let view = cx.new(|cx| Terminal::new(style(appearance), window, cx));
        window.focus(&view.focus_handle(cx), cx);
        window.activate_window();
        terminal = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    cx.run_until_parked();
    let mut scene = Scene {
        cx: &mut cx,
        window,
        terminal: terminal.context("The window has a content")?,
        alt: false,
    };
    // The output needs the size of the window, which the first drawing defines.
    scene.update(|_, _, _| {})?;
    scene.write(output)?;
    act(&mut scene)?;
    scene.update(|_, _, _| {})?;
    scene.update(|_, _, _| {})?;
    cx.capture_screenshot(window.into())
}

/// Returns colors like the ones of the app.
fn style(appearance: WindowAppearance) -> Style {
    let color = |value: u32| -> Hsla { rgb(value).into() };
    let (foreground, background, cursor, selection, ansi) = match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => (
            0xd5dde5,
            0x101b26,
            0x5fb7c7,
            0x27455c,
            [
                0x2a3a49, 0xe8776f, 0x7fc08a, 0xd9b56a, 0x74a9e0, 0xc293d6, 0x68bcc9, 0xc3ced8,
                0x6b7f92, 0xf49a92, 0x9ed7a7, 0xf0cf8a, 0x98c2f0, 0xd7b0e7, 0x8ed4de, 0xf2f6f9,
            ],
        ),
        _ => (
            0x1c2b39,
            0xfbfcfd,
            0x1f7687,
            0xc9e2ea,
            [
                0x1c2b39, 0xb3352c, 0x2c7a3b, 0x8a6100, 0x2560a8, 0x87429f, 0x1a7182, 0xb9c4ce,
                0x5f7285, 0xc9453b, 0x368a47, 0x9c7010, 0x3472bd, 0x9a55b2, 0x268294, 0xe4eaef,
            ],
        ),
    };
    Style {
        foreground: color(foreground),
        background: color(background),
        cursor: color(cursor),
        selection: color(selection),
        ansi: ansi.map(color),
        font_family: "Menlo".into(),
        font_size: px(13.),
    }
}

fn save(folder: &Path, name: &str, image: RgbaImage) -> Result<()> {
    let path = folder.join(format!("{name}.png"));
    let file = BufWriter::new(File::create(&path)?);
    // The window is opaque, so the image needs no transparency.
    let image = DynamicImage::from(DynamicImage::from(image).into_rgb8());
    image.write_with_encoder(PngEncoder::new_with_quality(
        file,
        CompressionType::Best,
        FilterType::Adaptive,
    ))?;
    println!("{}", path.display());
    Ok(())
}
