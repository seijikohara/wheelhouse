//! A view that shows the terminal of a program, such as a shell in a container.
//!
//! The crate has no connection to the program. The owner of a [`Terminal`]
//! passes the output of the program to [`Terminal::write`]. The owner sends the
//! bytes of [`TerminalEvent::Input`] to the program, and passes the size of
//! [`TerminalEvent::Resized`] on.
//!
//! Call [`init`] one time before the first terminal exists.

mod blocks;
mod frame;
mod input;
mod keys;
mod paint;
mod pointer;
mod screen;
mod scroll;
mod style;
mod terminal;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

// The examples pass text of an input method, which has no other public way.
#[doc(hidden)]
pub use input::TextInput;
pub use keys::OptionKey;
pub use style::Style;
pub use terminal::{Terminal, TerminalEvent};

use gpui_kit::{
    App, KeyBinding, NoAction, actions,
    component::input::{Copy, Paste, SelectAll},
};

/// The key context of a terminal.
pub const KEY_CONTEXT: &str = "Terminal";

actions!(
    terminal,
    [
        /// Removes the output above the line with the cursor. The crate defines
        /// no key for this command.
        Clear,
    ]
);

/// Defines the keys of the terminals.
///
/// The commands to copy, to paste, and to select all are the ones of the input
/// fields, so the same menu items work for both.
pub fn init(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        // The program receives these keys, not the views around the terminal.
        KeyBinding::new("tab", NoAction, context),
        KeyBinding::new("shift-tab", NoAction, context),
        KeyBinding::new("escape", NoAction, context),
    ]);
}
