use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

/// The terminal of this process
static TERMINAL: Terminal = Terminal::new();

#[derive(Debug)]
struct State {
    users: usize,
    is_listening: bool,
}

/// Lets either commands and prompts or the listener for keys use the terminal.
#[derive(Debug)]
struct Terminal {
    state: Mutex<State>,
    released: Notify,
}

impl Terminal {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State { users: 0, is_listening: false }),
            released: Notify::const_new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn enter(&'static self) -> TerminalUser {
        self.state().users += 1;
        // Created before the wait, so that a cancelled caller is not counted
        let user = TerminalUser(self);
        loop {
            // Created before the check, so that no notification is missed
            let released = self.released.notified();
            if !self.state().is_listening {
                return user;
            }
            released.await;
        }
    }

    fn try_listen(&'static self) -> Option<TerminalListener> {
        let mut state = self.state();
        if state.users > 0 || state.is_listening {
            return None;
        }
        state.is_listening = true;
        Some(TerminalListener(self))
    }
}

/// A command or a prompt that uses the terminal, until it is dropped.
#[derive(Debug)]
pub struct TerminalUser(&'static Terminal);

impl TerminalUser {
    /// Waits until nobody listens for keys. Several users can have the terminal
    /// at the same time.
    pub async fn enter() -> Self {
        TERMINAL.enter().await
    }

    /// Returns whether a command or a prompt uses the terminal or waits for it.
    pub fn is_active() -> bool {
        TERMINAL.state().users > 0
    }
}

impl Drop for TerminalUser {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.users = state.users.saturating_sub(1);
    }
}

/// The right to read keys from the terminal, until it is dropped.
#[derive(Debug)]
pub struct TerminalListener(&'static Terminal);

impl TerminalListener {
    /// Takes the terminal if nobody uses it.
    pub fn try_new() -> Option<Self> {
        TERMINAL.try_listen()
    }

    /// Returns whether a command or a prompt waits for the terminal.
    pub fn is_wanted(&self) -> bool {
        self.0.state().users > 0
    }
}

impl Drop for TerminalListener {
    fn drop(&mut self) {
        self.0.state().is_listening = false;
        self.0.released.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pretty_assertions::assert_eq;
    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn test_user_waits_for_the_listener() {
        static FIXTURE: Terminal = Terminal::new();
        let listener = FIXTURE.try_listen().unwrap();
        let user = tokio::spawn(FIXTURE.enter());
        tokio::task::yield_now().await;

        let while_listening = (listener.is_wanted(), user.is_finished());
        drop(listener);
        let is_entered = timeout(Duration::from_secs(5), user).await.is_ok();

        let actual = (while_listening, is_entered);
        let expected = ((true, false), true);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_listener_waits_for_all_users() {
        static FIXTURE: Terminal = Terminal::new();
        let first = FIXTURE.enter().await;
        let second = FIXTURE.enter().await;

        let with_two = FIXTURE.try_listen().is_some();
        drop(first);
        let with_one = FIXTURE.try_listen().is_some();
        drop(second);
        let without = FIXTURE.try_listen().is_some();

        let actual = [with_two, with_one, without];
        let expected = [false, false, true];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancelled_user_does_not_keep_the_terminal() {
        static FIXTURE: Terminal = Terminal::new();
        let listener = FIXTURE.try_listen().unwrap();

        let entered = timeout(Duration::from_millis(1), FIXTURE.enter()).await;

        let actual = (entered.is_ok(), listener.is_wanted());
        let expected = (false, false);
        assert_eq!(actual, expected);
    }
}
