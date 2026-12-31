//! The window and its parts.

mod broken_chain;
mod cluster;
mod commands;
mod contexts;
mod data_table;
mod details;
mod dialogs;
mod differences;
mod dock;
mod elements;
pub(crate) mod held_keys;
mod log_view;
mod namespaces;
mod notices;
mod object_commands;
mod pages;
mod palette;
mod ports;
pub mod shell;
mod shell_view;
mod sidebar;
#[cfg(test)]
mod tests;
mod title_bar;

pub use cluster::ClusterView;
pub use shell::Shell;
