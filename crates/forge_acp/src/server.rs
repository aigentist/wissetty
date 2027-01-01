//! Answers the requests of a client on stdin and stdout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    self, AgentCapabilities, AuthMethod, AuthMethodTerminal, CancelNotification,
    CloseSessionRequest, CloseSessionResponse, CreateElicitationRequest, ElicitationFormMode,
    ElicitationSessionScope, Implementation, InitializeRequest, InitializeResponse,
    ListSessionsRequest, ListSessionsResponse, LoadSessionRequest, LoadSessionResponse,
    McpCapabilities, NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionId,
    PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
    SessionCapabilities, SessionCloseCapabilities, SessionId, SessionInfo, SessionListCapabilities,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse, ToolCallId, ToolCallUpdate,
};
use agent_client_protocol::{Agent, Client as ClientRole, Error, Stdio};
use anyhow::Context;
use forge_api::{
    API, AppAPI, ClientAnswer, ClientQuestion, ClientRequest, ForgeConfig, SessionOptions,
};
use forge_domain::{Conversation, ConversationId, McpConfig};
use tokio::sync::mpsc;

use crate::convert;
use crate::options::Options;
use crate::session::Session;
use crate::turn::Client;

/// Most questions of a session that wait to be shown.
const MAX_WAITING_QUESTIONS: usize = 16;

/// Longest time that a new session waits for the lists of models.
const MODELS_LIMIT: Duration = Duration::from_secs(10);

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
    let loaded = sessions.clone();
    let prompted = sessions.clone();
    let cancelled = sessions.clone();
    let closed = sessions.clone();
    let configured = sessions.clone();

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
                    if let Some(session) = session {
                        let client = ConnectedClient { connection, session };
                        sessions.announce_commands(&client).await;
                    }
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: LoadSessionRequest, responder, connection| {
                let sessions = loaded.clone();
                let open = sessions.remove(&request.session_id);
                if let Some(session) = &open {
                    session.cancel();
                }
                let client = ConnectedClient { connection, session: request.session_id.clone() };
                tokio::spawn(async move {
                    if let Some(session) = open {
                        session.close().await;
                    }
                    let result = sessions.load(request, &client).await;
                    let is_loaded = result.is_ok();
                    let _ = responder.respond_with_result(result);
                    if is_loaded {
                        sessions.announce_commands(&client).await;
                    }
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ListSessionsRequest, responder, _connection| {
                tokio::spawn(async move {
                    let _ = responder.respond_with_result(list_sessions(request).await);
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
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _connection| {
                let result = match configured.get(&request.session_id) {
                    Some(session) => session.choose(&request),
                    None => Err(unknown_session(&request.session_id)),
                };
                responder.respond_with_result(result.map(SetSessionConfigOptionResponse::new))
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
                .load_session(true)
                .mcp_capabilities(McpCapabilities::new().http(true))
                .session_capabilities(
                    SessionCapabilities::new()
                        .close(SessionCloseCapabilities::new())
                        .list(SessionListCapabilities::new()),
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
        let can_answer = self.shows_forms.load(Ordering::Relaxed);
        let session = open_session(ConversationId::generate(), cwd, mcp_servers, can_answer)
            .await
            .map_err(convert::session_error)?;
        let id = SessionId::from(session.id().into_string());
        let config = session.config();
        self.lock().insert(id.clone(), Arc::new(session));
        Ok(NewSessionResponse::new(id).config_options(config))
    }

    /// Opens a saved conversation and shows all of it to the client.
    async fn load(
        &self,
        request: LoadSessionRequest,
        client: &impl Client,
    ) -> Result<LoadSessionResponse, Error> {
        let id = ConversationId::parse(&*request.session_id.0)
            .map_err(|_| unknown_session(&request.session_id))?;
        let cwd = session_directory(&request.cwd)?;
        let mcp_servers = convert::mcp_config(request.mcp_servers)?;
        let can_answer = self.shows_forms.load(Ordering::Relaxed);
        let session = open_session(id, cwd, mcp_servers, can_answer)
            .await
            .map_err(convert::session_error)?;
        let history = session
            .history()
            .await
            .map_err(convert::internal_error)?
            .ok_or_else(|| unknown_session(&request.session_id))?;
        for update in history {
            client.update(update);
        }
        let config = session.config();
        self.lock().insert(request.session_id, Arc::new(session));
        Ok(LoadSessionResponse::new().config_options(config))
    }

    /// Tells the client which commands its session has.
    async fn announce_commands(&self, client: &ConnectedClient) {
        if let Some(session) = self.get(&client.session) {
            let commands = convert::available_commands(session.commands().await);
            client.update(SessionUpdate::AvailableCommandsUpdate(commands));
        }
    }

    async fn close_all(&self) {
        let sessions: Vec<_> = self.lock().drain().map(|(_, session)| session).collect();
        futures::future::join_all(sessions.iter().map(|session| session.close())).await;
    }
}

fn unknown_session(id: &SessionId) -> Error {
    schema::Error::session_not_found(id.clone()).into()
}

/// Returns the real path of the directory for a session, on Windows without the
/// prefix `\\?\`. A terminal does not have it, and the saved conversations
/// belong to the exact path.
fn session_directory(cwd: &Path) -> Result<PathBuf, Error> {
    if !cwd.is_absolute() {
        return Err(convert::invalid_params(
            "The working directory must be an absolute path",
        ));
    }
    dunce::canonicalize(cwd)
        .ok()
        .filter(|cwd| cwd.is_dir())
        .ok_or_else(|| convert::invalid_params("The working directory does not exist"))
}

/// Lists the saved conversations of a directory, or of all directories, newest
/// first and in one page.
async fn list_sessions(request: ListSessionsRequest) -> Result<ListSessionsResponse, Error> {
    let cwd = request.cwd.as_deref().map(session_directory).transpose()?;
    let conversations = saved_conversations(cwd)
        .await
        .map_err(convert::internal_error)?;
    Ok(ListSessionsResponse::new(
        conversations
            .into_iter()
            .map(|(cwd, conversation)| session_info(cwd, conversation))
            .collect::<Vec<_>>(),
    ))
}

async fn saved_conversations(cwd: Option<PathBuf>) -> anyhow::Result<Vec<(PathBuf, Conversation)>> {
    // The list of all directories is the same in each of them
    let directory = cwd.clone().unwrap_or_else(std::env::temp_dir);
    let (requests, _) = mpsc::channel(1);
    let (api, config) = open_api(directory, McpConfig::default(), requests, false).await?;
    let limit = config.max_conversations;
    let Some(cwd) = cwd else {
        let (directories, conversations): (Vec<_>, Vec<_>) = api
            .get_conversations_of_all_workspaces(limit)
            .await?
            .into_iter()
            .map(|(directory, conversation)| ((conversation.id, directory), conversation))
            .unzip();
        let mut directories: HashMap<_, _> = directories.into_iter().collect();
        return Ok(Conversation::user_initiated(conversations)
            .into_iter()
            .filter_map(|it| Some((directories.remove(&it.id)?, it)))
            .collect());
    };
    let conversations = api.get_conversations(Some(limit)).await?;
    Ok(Conversation::user_initiated(conversations)
        .into_iter()
        .map(|conversation| (cwd.clone(), conversation))
        .collect())
}

fn session_info(cwd: PathBuf, conversation: Conversation) -> SessionInfo {
    let metadata = conversation.metadata;
    let updated_at = metadata.updated_at.unwrap_or(metadata.created_at);
    SessionInfo::new(conversation.id.into_string(), cwd)
        .title(conversation.title)
        .updated_at(updated_at.to_rfc3339())
}

/// Starts the application for one directory with the configuration of now.
async fn open_api(
    cwd: PathBuf,
    mcp_servers: McpConfig,
    requests: mpsc::Sender<ClientRequest>,
    can_answer: bool,
) -> anyhow::Result<(AppAPI, ForgeConfig)> {
    // Reads files and opens the database
    tokio::task::spawn_blocking(move || {
        let config = ForgeConfig::read().context("Failed to read the Wissetty configuration")?;
        let api = AppAPI::init_session(SessionOptions {
            cwd,
            config: config.clone(),
            mcp_servers,
            requests,
            can_answer,
        })?;
        Ok((api, config))
    })
    .await?
}

async fn open_session(
    id: ConversationId,
    cwd: PathBuf,
    mcp_servers: McpConfig,
    can_answer: bool,
) -> anyhow::Result<Session<AppAPI>> {
    let (requests, questions) = mpsc::channel(MAX_WAITING_QUESTIONS);
    let (api, config) = open_api(cwd, mcp_servers, requests, can_answer).await?;
    let shows_retries = !config
        .retry
        .as_ref()
        .is_some_and(|retry| retry.suppress_errors);
    let agent = api.get_active_agent().await.unwrap_or_default();
    // Fails here without a login, and not only with the first message
    api.get_agent_provider(agent.clone()).await?;
    api.set_active_agent(agent.clone()).await?;
    let (agents, models) = tokio::join!(
        api.get_agents(),
        api.get_known_provider_models(MODELS_LIMIT)
    );
    let options = Options::new(agents?, models, agent);
    Ok(Session::new(id, api, questions, shows_retries, options))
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
        let expected = [dunce::canonicalize(&fixture).ok(), None, None];
        assert_eq!(actual, expected);
    }
}
