//! Measures the time that the terminal view needs for long output.
//!
//! The example opens a window without a screen and starts no program. The times
//! are the ones of the main thread, without the work of the graphics processor.
//! GPUI draws a changed window at the end of each update, so each time contains
//! the interpretation and the drawing.
//!
//! ```sh
//! cargo run --release --package wheelhouse_terminal --example terminal_speed
//! ```

use std::{
    fmt::Write as _,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    AppContext as _, Entity, Focusable as _, HeadlessAppContext, Pixels, Size, WindowHandle,
    assets::Assets, base::Root, hsla, px, size,
};
use wheelhouse_terminal::{Style, Terminal};

/// A large window, with about 250 columns and 80 rows.
const WINDOW: Size<Pixels> = size(px(1_972.), px(1_296.));
/// The size of the long output.
const OUTPUT: usize = 10 * 1024 * 1024;
/// The time between two parts of the output, and more.
const STEP: Duration = Duration::from_millis(5);
/// The time after which the terminal has its size.
const SETTLE: Duration = Duration::from_millis(100);
const FRAMES: usize = 200;

/// The times of one kind of work.
#[derive(Default)]
struct Times(Vec<Duration>);

impl Times {
    fn measure<R>(&mut self, work: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let result = work();
        self.0.push(start.elapsed());
        result
    }

    fn report(mut self, name: &str) {
        self.0.sort_unstable();
        let total: Duration = self.0.iter().sum();
        let median = self.0.get(self.0.len() / 2).copied().unwrap_or_default();
        let longest = self.0.last().copied().unwrap_or_default();
        println!(
            "{name}: {} times, median {median:.2?}, longest {longest:.2?}, total {total:.2?}",
            self.0.len(),
        );
    }
}

struct Bench {
    cx: HeadlessAppContext,
    window: WindowHandle<Root>,
    terminal: Entity<Terminal>,
}

impl Bench {
    fn new() -> Result<Self> {
        let text_system = gpui_kit::platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), || {
            gpui_kit::platform::current_headless_renderer()
        });
        cx.update(|cx| {
            gpui_kit::init(cx);
            wheelhouse_terminal::init(cx);
        });
        let mut terminal = None;
        let window = cx.open_window(WINDOW, |window, cx| {
            let view = cx.new(|cx| Terminal::new(style(), window, cx));
            window.focus(&view.focus_handle(cx), cx);
            terminal = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let mut bench = Self {
            cx,
            window,
            terminal: terminal.context("The window has a content")?,
        };
        bench.draw()?;
        bench.pass(SETTLE);
        bench.draw()?;
        Ok(bench)
    }

    fn draw(&mut self) -> Result<()> {
        self.cx.update_window(self.window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
    }

    fn pass(&mut self, time: Duration) {
        self.cx.advance_clock(time);
        self.cx.run_until_parked();
    }

    fn write(&mut self, output: &[u8]) {
        self.cx
            .update(|cx| self.terminal.update(cx, |view, cx| view.write(output, cx)));
    }

    fn text(&mut self) -> String {
        self.cx.update(|cx| self.terminal.read(cx).text())
    }
}

fn main() -> Result<()> {
    let mut bench = Bench::new()?;
    long_output(&mut bench)?;
    full_screen(&mut bench)?;
    typing(&mut bench);
    Ok(())
}

/// Shows the output of `cat` with a file of 10 MB.
fn long_output(bench: &mut Bench) -> Result<()> {
    let mut output = String::with_capacity(OUTPUT + 200);
    let mut line = 0;
    while output.len() < OUTPUT {
        line += 1;
        writeln!(
            output,
            "2026-01-12T09:14:07Z \x1b[32mINFO\x1b[0m request {line} path=/orders/{} 注文 took={}ms\r",
            line * 7 % 1_000,
            line % 90,
        )?;
    }
    output += "end";
    let mut slices = Times::default();
    slices.measure(|| bench.write(output.as_bytes()));
    while !bench.text().ends_with("end") {
        ensure!(slices.0.len() < 1_000, "The output does not end");
        slices.measure(|| bench.pass(STEP));
    }
    slices.report("Parts of 10 MB");
    Ok(())
}

/// Draws a screen in which all characters and many colors change.
fn full_screen(bench: &mut Bench) -> Result<()> {
    let mut frames = Times::default();
    for frame in 0..FRAMES {
        let mut output = String::from("\x1b[H");
        for row in 0..80 {
            write!(output, "\x1b[{};1H", row + 1)?;
            for column in 0..31 {
                let color = (frame + row + column) % 216 + 16;
                write!(output, "\x1b[38;5;{color}m{:07} ", frame * row + column)?;
            }
        }
        frames.measure(|| bench.write(output.as_bytes()));
        bench.pass(STEP);
    }
    frames.report("Full screens with 2,480 colored words");
    Ok(())
}

/// Shows one character at a time.
fn typing(bench: &mut Bench) {
    let mut frames = Times::default();
    bench.write(b"\x1b[0m\x1b[H");
    for _ in 0..FRAMES {
        frames.measure(|| bench.write(b"a"));
        bench.pass(STEP);
    }
    frames.report("Characters");
}

fn style() -> Style {
    Style {
        foreground: hsla(0.6, 0.2, 0.9, 1.),
        background: hsla(0.6, 0.4, 0.1, 1.),
        cursor: hsla(0.5, 0.5, 0.6, 1.),
        selection: hsla(0.6, 0.4, 0.3, 1.),
        ansi: std::array::from_fn(|index| hsla(index as f32 / 16., 0.6, 0.6, 1.)),
        font_family: "Menlo".into(),
        font_size: px(13.),
    }
}
