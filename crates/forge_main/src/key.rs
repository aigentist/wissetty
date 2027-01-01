/// A key that the user presses while the agent works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))] // No listener creates one there
pub enum Key {
    /// The first character of a message. The input of the queue is open then.
    Message(char),
    /// Tab, to change a waiting message. Only when messages can be written.
    Edit,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
    PageUp,
    PageDown,
    /// Not pressed: a command or a question waits until the listener releases
    /// the terminal. Only while the navigation keys are on.
    Wanted,
}
