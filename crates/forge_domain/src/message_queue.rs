use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

#[derive(Debug, Default)]
struct State {
    /// The message that the agent loop is adding to the conversation.
    in_delivery: Option<String>,
    pending: VecDeque<String>,
    is_input_open: bool,
    is_closed: bool,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    input_closed: Notify,
}

/// A change to a waiting message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageEdit {
    /// Replaces the text and keeps the place in the order.
    Replace {
        /// Position in the list of `open_edit`
        position: usize,
        /// The new text
        text: String,
    },
    /// Removes the message.
    Withdraw {
        /// Position in the list of `open_edit`
        position: usize,
    },
}

/// The messages that the agent does not have yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaitingMessages {
    /// The message that is being delivered. It cannot be changed any more.
    pub in_delivery: Option<String>,
    /// The messages after it, the oldest first.
    pub pending: Vec<String>,
}

/// Messages that the user writes while the agent works. Clones share the same
/// messages.
///
/// The UI adds messages and the agent loop takes them. No message is taken
/// while an input is open, so the positions of the waiting messages stay the
/// same while the user edits one. The queue is closed when
/// the turn ends. From then on no input can be opened, so that a key typed
/// later stays in the terminal for the next program.
#[derive(Debug, Clone, Default)]
pub struct MessageQueue(Arc<Shared>);

impl MessageQueue {
    /// Creates an empty queue
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens the input if the turn still takes messages and the user typed a
    /// key for it. The turn can't end between the read and the opening.
    ///
    /// # Arguments
    ///
    /// * `read` - Reads the key without waiting. It is not called when the
    ///   queue is closed.
    pub fn open_input<T>(&self, read: impl FnOnce() -> Option<T>) -> Option<T> {
        let mut state = self.state();
        if state.is_closed {
            return None;
        }
        let key = read()?;
        state.is_input_open = true;
        Some(key)
    }

    /// Closes the input and adds the text the user sent with it, if any.
    pub fn close_input(&self, text: Option<String>) {
        let mut state = self.state();
        state.pending.extend(text);
        state.is_input_open = false;
        drop(state);
        self.0.input_closed.notify_waiters();
    }

    /// Waits until no input is open.
    pub async fn wait_for_input(&self) {
        loop {
            // Created before the check, so that no notification is missed
            let closed = self.0.input_closed.notified();
            if !self.state().is_input_open {
                return;
            }
            closed.await;
        }
    }

    /// Opens the input to edit a waiting message and returns the waiting
    /// messages, the oldest first. Returns nothing and opens no input if no
    /// message waits or the queue is closed.
    pub fn open_edit(&self) -> Option<Vec<String>> {
        let mut state = self.state();
        if state.is_closed || state.pending.is_empty() {
            return None;
        }
        state.is_input_open = true;
        Some(state.pending.iter().cloned().collect())
    }

    /// Closes the input that `open_edit` opened and applies the change.
    ///
    /// # Arguments
    ///
    /// * `edit` - The change, or nothing to keep all messages
    pub fn close_edit(&self, edit: Option<MessageEdit>) {
        let mut state = self.state();
        match edit {
            Some(MessageEdit::Replace { position, text }) => {
                if let Some(message) = state.pending.get_mut(position) {
                    *message = text;
                }
            }
            Some(MessageEdit::Withdraw { position }) => {
                state.pending.remove(position);
            }
            None => {}
        }
        drop(state);
        self.close_input(None);
    }

    /// Takes the oldest message for delivery. Waits until no input is open if a
    /// message waits. Returns nothing if no message waits. `delivered` must
    /// follow when the delivery ends, otherwise the message counts as not
    /// delivered.
    pub async fn next(&self) -> Option<String> {
        loop {
            // Created before the check, so that no notification is missed
            let closed = self.0.input_closed.notified();
            {
                let mut state = self.state();
                if state.pending.is_empty() {
                    return None;
                }
                if !state.is_input_open {
                    state.in_delivery = state.pending.pop_front();
                    return state.in_delivery.clone();
                }
            }
            closed.await;
        }
    }

    /// Removes the message that `next` returned.
    pub fn delivered(&self) {
        self.state().in_delivery = None;
    }

    /// Returns the messages that the agent does not have yet.
    pub fn snapshot(&self) -> WaitingMessages {
        let state = self.state();
        WaitingMessages {
            in_delivery: state.in_delivery.clone(),
            pending: state.pending.iter().cloned().collect(),
        }
    }

    /// Closes the queue if no message is pending and no input is open. Returns
    /// whether the queue is closed.
    pub fn close_if_empty(&self) -> bool {
        let mut state = self.state();
        state.is_closed |=
            state.in_delivery.is_none() && state.pending.is_empty() && !state.is_input_open;
        state.is_closed
    }

    /// Closes the queue. Messages that were not delivered stay in it.
    pub fn close(&self) {
        self.state().is_closed = true;
    }

    /// Removes and returns all messages that were not delivered.
    pub fn take_all(&self) -> Vec<String> {
        let mut state = self.state();
        let in_delivery = state.in_delivery.take();
        in_delivery
            .into_iter()
            .chain(state.pending.drain(..))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pretty_assertions::assert_eq;

    use super::*;

    fn queue(messages: &[&str]) -> MessageQueue {
        let queue = MessageQueue::new();
        for text in messages {
            queue.close_input(Some(text.to_string()));
        }
        queue
    }

    #[tokio::test]
    async fn test_queue_with_a_message_or_an_open_input_does_not_close() {
        let fixture = MessageQueue::new();

        fixture.open_input(|| Some(':'));
        let with_input = fixture.close_if_empty();
        fixture.close_input(Some("first".to_string()));
        let with_message = fixture.close_if_empty();
        fixture.next().await;
        let in_delivery = fixture.close_if_empty();
        fixture.delivered();
        let empty = fixture.close_if_empty();

        let actual = [with_input, with_message, in_delivery, empty];
        let expected = [false, false, false, true];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_closed_queue_does_not_read_a_key() {
        let fixture = MessageQueue::new();
        fixture.close();
        let mut is_read = false;

        let key = fixture.open_input(|| {
            is_read = true;
            Some(':')
        });

        let actual = (key, is_read);
        let expected = (None, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_messages_keep_their_order() {
        let fixture = queue(&["first", "second", "third"]);

        let first = fixture.next().await;
        fixture.delivered();

        let actual = (first, fixture.take_all());
        let expected = (
            Some("first".to_string()),
            vec!["second".to_string(), "third".to_string()],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_wait_ends_when_the_input_closes() {
        let fixture = MessageQueue::new();
        fixture.open_input(|| Some(':'));
        let waiting = tokio::spawn({
            let queue = fixture.clone();
            async move { queue.wait_for_input().await }
        });

        tokio::time::sleep(Duration::from_secs(1)).await;
        let before = waiting.is_finished();
        fixture.close_input(None);
        waiting.await.unwrap();

        let actual = before;
        let expected = false;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_edit_keeps_the_order() {
        let fixture = queue(&["first", "second", "third"]);

        let listed = fixture.open_edit();
        let text = "changed".to_string();
        fixture.close_edit(Some(MessageEdit::Replace { position: 1, text }));
        fixture.open_edit();
        fixture.close_edit(Some(MessageEdit::Withdraw { position: 0 }));
        fixture.open_edit();
        fixture.close_edit(None);

        let actual = (listed, fixture.take_all());
        let expected = (
            Some(["first", "second", "third"].map(String::from).to_vec()),
            ["changed", "third"].map(String::from).to_vec(),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_message_in_delivery_cannot_be_edited_and_is_not_lost() {
        let fixture = queue(&["first"]);

        fixture.next().await;

        let actual = (fixture.open_edit(), fixture.snapshot(), fixture.take_all());
        let in_delivery = Some("first".to_string());
        let expected = (
            None,
            WaitingMessages { in_delivery, pending: vec![] },
            vec!["first".to_string()],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_no_delivery_during_an_edit() {
        let fixture = queue(&["first", "second"]);
        fixture.open_edit();
        let delivery = tokio::spawn({
            let queue = fixture.clone();
            async move { queue.next().await }
        });

        tokio::time::sleep(Duration::from_secs(1)).await;
        let is_finished = delivery.is_finished();
        fixture.close_edit(Some(MessageEdit::Withdraw { position: 0 }));

        let actual = (is_finished, delivery.await.unwrap());
        let expected = (false, Some("second".to_string()));
        assert_eq!(actual, expected);
    }
}
