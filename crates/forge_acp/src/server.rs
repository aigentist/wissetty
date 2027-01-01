//! Answers the requests of a client on stdin and stdout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    self, AgentCapabilities, AuthMethod, AuthMethodTerminal, CancelNotification,
    CloseSessionRequest, CloseSessionResponse, CreateElicitationRequest, ElicitationFormMode,
    ElicitationSessionScope, Implementation, InitializeRequest, InitializeResponse,
    McpCapabilities, NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionId,
    PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
    SessionCapabilities, SessionCloseCapabilities, SessionId, SessionNotification, SessionUpdate,
    ToolCallId, ToolCallUpdate,
};
use agent_client_protocol::{Agent, Client as ClientRole, Error, Stdio};
use anyhow::Context;
use forge_api::{API, AppAPI, ClientAnswer, ClientQuestion, ForgeConfig, SessionOptions};
use tokio::sync::mpsc;

use crate::convert;
use crate::session::Session;
use crate::turn::Client;

/// Most questions of a session that wait to be shown.
const MAX_WAITING_QUESTIONS: usize = 16;

/// Works as an agent for the client on stdin and stdout until it closes stdin.
/// Then all turns are cancelled, and their conversations stay saved.
///
/// # Arguments
/// * `version` - Version of the application, shown by the client
///
/// # Errors
/// Returns an error if the connection fails.
pub async fn serve(version: String) -> anyhow::Result<()> {
    let sessions = Arc::new(Sessions::default());
    let result = connect(version, &sessions).await;
    sessions.close_all().await;
    result.context("The connection to the editor failed")
}

async fn connect(version: String, sessions: &Arc<Sessions>) -> Result<(), Error> {
    let initialized = sessions.clone();
    let created = sessions.clone();
    let prompted = sessions.clone();
    let cancelled = sessions.clone();
    let closed = sessions.clone();

    // The connection waits for each handler before it reads on, so they only
    // start the work. This keeps the order of the messages: a cancel right
    // after a prompt finds the turn of this prompt.
    Agent
        .v1()
        .name("wissetty")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _connection| {
                initialized
                    .shows_forms
                    .store(shows_forms(&request), Ordering::Relaxed);
                responder.respond(initialize_response(&version, &request))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, connection| {
                let sessions = created.clone();
                tokio::spawn(async move {
                    let result = sessions.create(request).await;
                    let session = result.as_ref().ok().map(|it| it.session_id.clone());
                    let _ = responder.respond_with_result(result);
                    // Only now does the client know the session
                    if let Some(id) = session
                        && let Some(session) = sessions.get(&id)
                    {
                        let commands = convert::available_commands(session.commands().await);
                        let client = ConnectedClient { connection, session: id };
                        client.update(SessionUpdate::AvailableCommandsUpdate(commands));
                    }
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
                let (session, text) = match prompted.find(&request) {
                    Ok(found) => found,
                    Err(error) => return responder.respond_with_error(error),
                };
                let Some(turn) = session.begin() else {
                    let mut error = Error::invalid_request();
                    error.message = "The session already works on a prompt".to_string();
                    return responder.respond_with_error(error);
                };
                let client = ConnectedClient { connection, session: request.session_id };
                tokio::spawn(async move {
                    let result = session.prompt(&client, text, turn).await;
                    let _ = responder.respond_with_result(
                        result
                            .map(PromptResponse::new)
                            .map_err(convert::internal_error),
                    );
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |request: CancelNotification, _connection| {
                if let Some(session) = cancelled.get(&request.session_id) {
                    session.cancel();
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: CloseSessionRequest, responder, _connection| {
                let Some(session) = closed.remove(&request.session_id) else {
                    return responder.respond_with_error(unknown_session(&request.session_id));
                };
                // Before the next message, which can be the answer to a
                // question
                session.cancel();
                tokio::spawn(async move {
                    session.close().await;
                    drop(session);
                    let _ = responder.respond(CloseSessionResponse::new());
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(Stdio::new())
        .await
}

/// Whether the client can show a question of the agent as a form.
fn shows_forms(request: &InitializeRequest) -> bool {
    let elicitation = request.client_capabilities.elicitation.as_ref();
    elicitation.is_some_and(|elicitation| elicitation.supports_form())
}

fn initialize_response(version: &str, request: &InitializeRequest) -> InitializeResponse {
    let has_terminal = request.client_capabilities.auth.terminal;
    InitializeResponse::new(ProtocolVersion::V1)
        .agent_info(Implementation::new("wissetty", version).title("Wissetty".to_string()))
        .agent_capabilities(
            AgentCapabilities::new()
                .mcp_capabilities(McpCapabilities::new().http(true))
                .session_capabilities(
                    SessionCapabilities::new().close(SessionCloseCapabilities::new()),
                ),
        )
        .auth_methods(
            has_terminal
                .then(setup_method)
                .into_iter()
                .collect::<Vec<_>>(),
        )
}

/// The sign-in that the client starts in a terminal. It adds the arguments to
/// those that start this agent.
fn setup_method() -> AuthMethod {
    // The terminal can start in a directory without the `.env` file that turned
    // the experiment on
    let env = HashMap::from([("WISSETTY_ACP".to_string(), "true".to_string())]);
    AuthMethod::Terminal(
        AuthMethodTerminal::new("login", "Sign in to Wissetty")
            .description("Choose a provider and a model in a terminal".to_string())
            .args(vec!["login".to_string()])
            .env(env),
    )
}

/// The open sessions of the connection.
#[derive(Default)]
struct Sessions {
    open: Mutex<HashMap<SessionId, Arc<Session<AppAPI>>>>,
    /// Whether the client can show a question of the agent as a form
    shows_forms: AtomicBool,
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Arc<Session<AppAPI>>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, id: &SessionId) -> Option<Arc<Session<AppAPI>>> {
        self.lock().get(id).cloned()
    }

    fn remove(&self, id: &SessionId) -> Option<Arc<Session<AppAPI>>> {
        self.lock().remove(id)
    }

    fn find(&self, request: &PromptRequest) -> Result<(Arc<Session<AppAPI>>, String), Error> {
        let session = self
            .get(&request.session_id)
            .ok_or_else(|| unknown_session(&request.session_id))?;
        Ok((session, convert::prompt_text(&request.prompt)?))
    }

    async fn create(&self, request: NewSessionRequest) -> Result<NewSessionResponse, Error> {
        let cwd = session_directory(&request.cwd)?;
        let mcp_servers = convert::mcp_config(request.mcp_servers)?;
        let session = open_session(cwd, mcp_servers, self.shows_forms.load(Ordering::Relaxed))
            .await
            .map_err(convert::session_error)?;
        let id = SessionId::from(session.id().into_string());
        self.lock().insert(id.clone(), Arc::new(session));
        Ok(NewSessionResponse::new(id))
    }

    async fn close_all(&self) {
        let sessions: Vec<_> = self.lock().drain().map(|(_, session)| session).collect();
        futures::future::join_all(sessions.iter().map(|session| session.close())).await;
    }
}

fn unknown_session(id: &SessionId) -> Error {
    schema::Error::session_not_found(id.clone()).into()
}

/// Returns the real path of the directory for a session.
fn session_directory(cwd: &Path) -> Result<PathBuf, Error> {
    if !cwd.is_absolute() {
        return Err(convert::invalid_params(
            "The working directory must be an absolute path",
        ));
    }
    cwd.canonicalize()
        .ok()
        .filter(|cwd| cwd.is_dir())
        .ok_or_else(|| convert::invalid_params("The working directory does not exist"))
}

async fn open_session(
    cwd: PathBuf,
    mcp_servers: forge_domain::McpConfig,
    can_answer: bool,
) -> anyhow::Result<Session<AppAPI>> {
    let (requests, questions) = mpsc::channel(MAX_WAITING_QUESTIONS);
    // Reads files and opens the database
    let (api, shows_retries) = tokio::task::spawn_blocking(move || {
        let config = ForgeConfig::read().context("Failed to read the Wissetty configuration")?;
        let shows_retries = !config
            .retry
            .as_ref()
            .is_some_and(|retry| retry.suppress_errors);
        let api = AppAPI::init_session(SessionOptions {
            cwd,
            config,
            mcp_servers,
            requests,
            can_answer,
        })?;
        anyhow::Ok((api, shows_retries))
    })
    .await??;
    let agent = api.get_active_agent().await.unwrap_or_default();
    // Fails here without a login, and not only with the first message
    api.get_agent_provider(agent.clone()).await?;
    api.set_active_agent(agent).await?;
    Ok(Session::new(api, questions, shows_retries))
}

/// Reaches the client for one session.
struct ConnectedClient {
    connection: ConnectionTo<ClientRole>,
    session: SessionId,
}

impl Client for ConnectedClient {
    fn update(&self, update: SessionUpdate) {
        let notification = SessionNotification::new(self.session.clone(), update);
        if let Err(error) = self.connection.send_notification(notification) {
            // The turn is cancelled when the connection has ended
            tracing::debug!(%error, "An update did not reach the editor");
        }
    }

    async fn ask_permission(
        &self,
        call: ToolCallUpdate,
        options: Vec<PermissionOption>,
    ) -> Option<PermissionOptionId> {
        let request = RequestPermissionRequest::new(self.session.clone(), call, options);
        match self.connection.send_request(request).block_task().await {
            Ok(response) => match response.outcome {
                RequestPermissionOutcome::Selected(selected) => Some(selected.option_id),
                _ => None,
            },
            Err(error) => {
                // Only the code, because the text comes from the editor
                tracing::warn!(code = ?error.code, "The editor did not answer a permission question");
                None
            }
        }
    }

    async fn ask_question(
        &self,
        call: Option<ToolCallId>,
        question: ClientQuestion,
    ) -> Option<ClientAnswer> {
        let scope = ElicitationSessionScope::new(self.session.clone()).tool_call_id(call);
        let form = ElicitationFormMode::new(scope, convert::question_form(&question.kind));
        let request = CreateElicitationRequest::new(form, question.text);
        match self.connection.send_request(request).block_task().await {
            Ok(response) => convert::question_answer(&question.kind, response.action),
            Err(error) => {
                // Only the code, because the text comes from the editor
                tracing::warn!(code = ?error.code, "The editor did not answer a question");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_directory_must_be_absolute_and_exist() {
        let fixture = std::env::temp_dir();
        let actual = [
            session_directory(&fixture).ok(),
            session_directory(Path::new("src")).ok(),
            session_directory(&fixture.join("wissetty-does-not-exist")).ok(),
        ];
        let expected = [fixture.canonicalize().ok(), None, None];
        assert_eq!(actual, expected);
    }
}
