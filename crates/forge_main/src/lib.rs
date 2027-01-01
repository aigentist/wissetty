mod acp;
mod acp_setup;
mod agent_panel;
mod agent_threads;
mod agent_view;
mod backup;
pub mod banner;
mod cli;
mod clipboard;
mod command_lines;
mod completer;
mod conversation_selector;
mod display_constants;
mod editor;
mod error;
mod experiments;
mod file_link;
mod highlighter;
mod info;
mod inline_image;
mod input;
mod key;
#[cfg(unix)]
mod key_listener;
#[cfg(not(unix))]
#[path = "key_listener_unsupported.rs"]
mod key_listener;
mod live_input;
mod logs;
mod migrate;
mod model;
mod oauth_callback;
mod pasted_image;
mod porcelain;
mod prompt;
mod sandbox;
mod shell;
mod state;
mod status_line;
mod stream_renderer;
mod terminal_input;
mod terminal_output;
mod title_display;
mod tool_layout;
mod tools_display;
mod ui;
mod update;
mod utils;

pub use acp::{ensure_acp_is_on, run_acp};
pub use acp_setup::{Editor, run_acp_setup};
pub use cli::{AcpCommand, AcpCommandGroup, Cli, ListCommand, ListCommandGroup, TopLevelCommand};
pub use migrate::migrate_config;
pub use sandbox::Sandbox;
pub use title_display::*;
pub use ui::UI;

/// Leaves the view of a subagent and restores the terminal settings, if keys
/// are read. It can be called from a panic hook and from any thread.
pub fn clean_up_terminal() {
    agent_view::leave_alternate_screen();
    key_listener::restore_terminal();
}
