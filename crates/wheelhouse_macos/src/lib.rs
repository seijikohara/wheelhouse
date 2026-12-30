//! Calls macOS for Wheelhouse.

mod defaults;
mod instance;
mod termination;
mod window_frame;

pub use defaults::{read_text, write_text};
pub use instance::show_earlier_instance;
pub use termination::ask_before_quit;
pub use window_frame::WindowFrame;
