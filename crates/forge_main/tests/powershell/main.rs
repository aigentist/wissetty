//! Tests of the PowerShell plugin in a real PowerShell.
//!
//! `WISSETTY_TEST_PWSH` names the program. Without it, the tests use the `pwsh`
//! of the system, and do nothing when there is none.

mod commands;
mod follow_up;
mod plugin;
#[allow(dead_code)] // These tests need only a part of it
#[path = "../scripted_provider/mod.rs"]
mod scripted_provider;
mod terminal;
