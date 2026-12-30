use forge_domain::MessageQueue;

use crate::key::Key;

/// Does nothing, because there is no listener.
#[allow(dead_code)] // For the clean-up of the agent view
pub fn restore_terminal() {}

/// Messages while the agent works need a Unix terminal, so there is never a
/// listener on this system.
pub enum KeyListener {}

impl KeyListener {
    /// Returns whether the user can write in the terminal of this program.
    pub fn is_supported() -> bool {
        false
    }

    /// Returns nothing.
    pub fn new(
        _messages: Option<MessageQueue>,
        _is_any_key: bool,
        _before_release: fn(),
    ) -> Option<Self> {
        None
    }

    /// Never called, because there is no listener.
    #[allow(dead_code)] // For the agent view
    pub fn set_navigation(&mut self, _is_on: bool) {
        match *self {}
    }

    /// Never called, because there is no listener.
    #[allow(dead_code)] // For the agent view
    pub fn is_wanted(&self) -> bool {
        match *self {}
    }

    /// Never called, because there is no listener.
    pub async fn next_key(&mut self) -> Key {
        match *self {}
    }

    /// Never called, because there is no listener.
    pub fn close_input(&self, _text: Option<String>) {
        match *self {}
    }
}
