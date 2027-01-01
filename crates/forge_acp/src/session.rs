//! A session of a client: one conversation in one directory.

use agent_client_protocol::v1::schema::StopReason;
use forge_api::{API, PermissionRequest};
use forge_domain::{
    AgentThread, ChatRequest, Conversation, ConversationId, Event, EventValue, ThreadId,
};
use tokio::sync::{Mutex, mpsc, watch};
use uuid::Uuid;

use crate::turn::{self, Client, Events};
use crate::updates::Updates;

/// One conversation with its own application instance.
pub struct Session<A> {
    id: ConversationId,
    api: A,
    shows_retries: bool,
    permissions: Mutex<mpsc::Receiver<PermissionRequest>>,
    /// Cancels the running turn. Only a turn has a receiver.
    cancel: watch::Sender<bool>,
}

impl<A> Session<A> {
    /// Creates a session with a new conversation.
    ///
    /// # Arguments
    /// * `api` - The application instance of this session
    /// * `permissions` - Gets the permission questions of this instance
    /// * `shows_retries` - Whether the user sees why a request is repeated
    pub fn new(
        api: A,
        permissions: mpsc::Receiver<PermissionRequest>,
        shows_retries: bool,
    ) -> Self {
        Self {
            id: ConversationId::generate(),
            api,
            shows_retries,
            permissions: Mutex::new(permissions),
            cancel: watch::Sender::new(false),
        }
    }

    /// The conversation of this session.
    pub fn id(&self) -> ConversationId {
        self.id
    }

    /// Reserves the session for a turn. Returns none while another one runs.
    /// Must not be called at the same time from several threads.
    pub fn begin(&self) -> Option<watch::Receiver<bool>> {
        if self.cancel.receiver_count() > 0 {
            return None;
        }
        self.cancel.send_replace(false);
        Some(self.cancel.subscribe())
    }

    /// Cancels the running turn, if there is one.
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    /// Cancels the running turn and waits until it has ended.
    pub async fn close(&self) {
        self.cancel();
        self.cancel.closed().await;
    }
}

impl<A: API> Session<A> {
    /// Runs a turn.
    ///
    /// # Arguments
    /// * `client` - Shows the updates and answers the questions
    /// * `text` - The message of the user
    /// * `turn` - The reservation from [`Session::begin`]
    ///
    /// # Errors
    /// Returns the error that has ended the turn.
    pub async fn prompt(
        &self,
        client: &impl Client,
        text: String,
        mut turn: watch::Receiver<bool>,
    ) -> anyhow::Result<StopReason> {
        let updates = Updates::new(Uuid::new_v4().to_string(), self.shows_retries);
        let mut permissions = self.permissions.lock().await;
        turn::run(
            client,
            self.chat(text),
            &mut permissions,
            &mut turn,
            updates,
        )
        .await
    }

    async fn chat(&self, text: String) -> anyhow::Result<Events> {
        // Only now, so that a session without a prompt leaves nothing behind
        if self.api.conversation(&self.id).await?.is_none() {
            self.api
                .upsert_conversation(Conversation::new(self.id))
                .await?;
        }
        let event = Event::new(EventValue::text(text));
        let thread = AgentThread::new(ThreadId::generate()).is_detached(true);
        let request = ChatRequest::new(event, self.id).thread(thread);
        self.api.chat(request).await
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn fixture() -> Session<()> {
        let (_, permissions) = mpsc::channel(1);
        Session::new((), permissions, true)
    }

    #[test]
    fn test_only_one_turn_at_a_time() {
        let fixture = fixture();
        let first = fixture.begin();
        let second = fixture.begin().is_some();
        drop(first);
        let actual = (second, fixture.begin().is_some());
        let expected = (false, true);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_cancel_does_not_reach_the_next_turn() {
        let fixture = fixture();
        let first = fixture.begin().unwrap();
        fixture.cancel();
        let is_first_cancelled = *first.borrow();
        drop(first);
        fixture.cancel();
        let actual = (is_first_cancelled, *fixture.begin().unwrap().borrow());
        let expected = (true, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_close_waits_for_the_turn() {
        let fixture = fixture();
        let mut turn = fixture.begin().unwrap();
        let work = async move {
            turn.wait_for(|is_cancelled| *is_cancelled).await.unwrap();
            tokio::task::yield_now().await;
            drop(turn);
            "ended"
        };
        let mut work = std::pin::pin!(work);
        let actual = tokio::select! {
            biased;
            () = fixture.close() => "closed too early",
            result = &mut work => result,
        };
        fixture.close().await;
        let expected = "ended";
        assert_eq!(actual, expected);
    }
}
