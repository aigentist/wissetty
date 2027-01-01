//! A session of a client: one conversation in one directory.

use std::sync::PoisonError;

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    SessionConfigOption, SessionUpdate, SetSessionConfigOptionRequest, StopReason,
};
use forge_api::{API, PermissionRequest};
use forge_domain::{
    AgentThread, ChatRequest, Conversation, ConversationId, Event, EventValue, ThreadId,
};
use tokio::sync::{Mutex, mpsc, watch};
use uuid::Uuid;

use crate::options::{Choice, Options};
use crate::replay;
use crate::turn::{self, Client, Events};
use crate::updates::Updates;

/// One conversation with its own application instance.
pub struct Session<A> {
    id: ConversationId,
    api: A,
    shows_retries: bool,
    options: std::sync::Mutex<Options>,
    permissions: Mutex<mpsc::Receiver<PermissionRequest>>,
    /// Cancels the running turn. Only a turn has a receiver.
    cancel: watch::Sender<bool>,
}

/// The reservation of a session for one turn.
pub struct Turn {
    is_cancelled: watch::Receiver<bool>,
    /// What was chosen when the client sent the prompt
    choice: Choice,
}

impl<A> Session<A> {
    /// Creates a session for a new or a saved conversation.
    ///
    /// # Arguments
    /// * `id` - The conversation
    /// * `api` - The application instance of this session
    /// * `permissions` - Gets the permission questions of this instance
    /// * `shows_retries` - Whether the user sees why a request is repeated
    /// * `options` - What the user can choose
    pub fn new(
        id: ConversationId,
        api: A,
        permissions: mpsc::Receiver<PermissionRequest>,
        shows_retries: bool,
        options: Options,
    ) -> Self {
        Self {
            id,
            api,
            shows_retries,
            options: std::sync::Mutex::new(options),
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
    pub fn begin(&self) -> Option<Turn> {
        if self.cancel.receiver_count() > 0 {
            return None;
        }
        self.cancel.send_replace(false);
        Some(Turn {
            is_cancelled: self.cancel.subscribe(),
            choice: self.options().choice(),
        })
    }

    /// What the user can choose, with the chosen values.
    pub fn config(&self) -> Vec<SessionConfigOption> {
        self.options().to_config()
    }

    /// Changes one option for the next prompts and returns all of them. A
    /// running turn keeps its values.
    ///
    /// # Errors
    /// Returns an error if the option or the value is not offered.
    pub fn choose(
        &self,
        request: &SetSessionConfigOptionRequest,
    ) -> Result<Vec<SessionConfigOption>, Error> {
        let mut options = self.options();
        options.choose(&request.config_id.0, &request.value)?;
        Ok(options.to_config())
    }

    fn options(&self) -> std::sync::MutexGuard<'_, Options> {
        self.options.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// Returns the updates that show the saved conversation again, or none if
    /// it does not exist.
    ///
    /// # Errors
    /// Returns an error if the conversation cannot be read.
    pub async fn history(&self) -> anyhow::Result<Option<Vec<SessionUpdate>>> {
        let Some(conversation) = self.api.conversation(&self.id).await? else {
            return Ok(None);
        };
        let replaced = self.api.replaced_messages(&self.id).await?;
        let messages = conversation.context.unwrap_or_default().messages;
        Ok(Some(replay::history(messages, replaced)))
    }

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
        mut turn: Turn,
    ) -> anyhow::Result<StopReason> {
        let updates = Updates::new(Uuid::new_v4().to_string(), self.shows_retries);
        let mut permissions = self.permissions.lock().await;
        turn::run(
            client,
            self.chat(text, turn.choice),
            &mut permissions,
            &mut turn.is_cancelled,
            updates,
        )
        .await
    }

    async fn chat(&self, text: String, choice: Choice) -> anyhow::Result<Events> {
        self.api.set_active_agent(choice.agent).await?;
        self.api.set_agent_override(choice.settings).await;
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
        let id = ConversationId::generate();
        Session::new(id, (), permissions, true, Options::default())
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
        let is_first_cancelled = *first.is_cancelled.borrow();
        drop(first);
        fixture.cancel();
        let actual = (
            is_first_cancelled,
            *fixture.begin().unwrap().is_cancelled.borrow(),
        );
        let expected = (true, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_close_waits_for_the_turn() {
        let fixture = fixture();
        let mut turn = fixture.begin().unwrap();
        let work = async move {
            turn.is_cancelled
                .wait_for(|is_cancelled| *is_cancelled)
                .await
                .unwrap();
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
