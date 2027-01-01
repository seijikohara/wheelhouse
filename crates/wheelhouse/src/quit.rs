//! The end of the app.
//!
//! ⌘Q, the command Quit of the Dock, and a logout all lead to `terminate:` of
//! AppKit. AppKit then asks [`QuitQuestion`]. The window has the answer, because it
//! knows the running changes, the changed YAML, and the open shells. The app quits
//! after its window closed, and after all work with a [`Delay`] ended.

use std::{
    cell::{Cell, RefCell},
    mem,
    rc::Rc,
};

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::{FutureExt as _, StreamExt as _};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Entity, Global};

use crate::ui::Shell;

/// Delays the end of the app until the caller drops the value. The app has no window during
/// the delay, so the window must stop long work before it closes.
pub struct Delay {
    _end: UnboundedSender<()>,
}

impl Delay {
    pub fn new(cx: &mut App) -> Self {
        Self {
            _end: cx.default_global::<Delays>().sender.clone(),
        }
    }
}

/// All values of [`Delay`]. The receiver ends together with the last sender.
struct Delays {
    sender: UnboundedSender<()>,
    ends: UnboundedReceiver<()>,
}

impl Default for Delays {
    fn default() -> Self {
        let (sender, ends) = unbounded();
        Self { sender, ends }
    }
}

impl Global for Delays {}

/// The question whether the app can quit now.
#[derive(Clone, Default)]
pub struct QuitQuestion {
    /// `None` means that the app has no window.
    window: Rc<RefCell<Option<Window>>>,
    /// Whether the app waits for the end of a [`Delay`] without a window.
    is_waiting: Rc<Cell<bool>>,
    /// Whether the user opened the app during the wait.
    starts_again: Rc<Cell<bool>>,
}

#[derive(Clone)]
struct Window {
    handle: AnyWindowHandle,
    shell: Entity<Shell>,
    app: AsyncApp,
}

impl QuitQuestion {
    /// Makes AppKit ask. The app must not run yet.
    pub fn install(&self) {
        let question = self.clone();
        if !wheelhouse_macos::ask_before_quit(move || question.can_quit()) {
            log::error!("the app cannot ask before it quits");
        }
    }

    /// Asks the window from now on, and quits the app after the window closed.
    pub fn follow(&self, handle: AnyWindowHandle, shell: &Entity<Shell>, cx: &mut App) {
        *self.window.borrow_mut() = Some(Window {
            handle,
            shell: shell.clone(),
            app: cx.to_async(),
        });
        let this = self.clone();
        cx.on_window_closed(move |cx, _| {
            *this.window.borrow_mut() = None;
            let Delays { sender, mut ends } = mem::take(cx.default_global());
            drop(sender);
            if ends.next().now_or_never().is_some() {
                // No command opens the window again. AppKit asks a second time.
                cx.quit();
                return;
            }
            this.is_waiting.set(true);
            let this = this.clone();
            cx.spawn(async move |cx| {
                ends.next().await;
                this.is_waiting.set(false);
                cx.update(|cx| {
                    if this.starts_again.get() {
                        cx.restart();
                    } else {
                        cx.quit();
                    }
                });
            })
            .detach();
        })
        .detach();
    }

    /// Starts the app again after the wait for a [`Delay`], because the user opened the app.
    /// A window opens only after the next start.
    pub fn start_again(&self) {
        self.starts_again.set(self.is_waiting.get());
    }

    /// Returns whether the app can quit. Otherwise, the window shows the reason.
    pub fn can_quit(&self) -> bool {
        if self.is_waiting.get() {
            return false;
        }
        let Some(mut window) = self.window.borrow().clone() else {
            return true;
        };
        let answer = window.handle.update(&mut window.app, |_, handle, cx| {
            window
                .shell
                .update(cx, |shell, cx| shell.can_close(handle, cx))
        });
        // AppKit can ask while GPUI updates the app. No answer is a refusal, because
        // a change can run.
        answer.unwrap_or_else(|error| {
            log::warn!("the app does not quit, because the window is busy: {error}");
            false
        })
    }
}
