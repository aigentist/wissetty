//! Runs the real binary as an agent for an editor. The commands of the tests
//! exist on every system, because they also run on Windows.

mod scripted_provider;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthCapabilities, CancelNotification, ClientCapabilities, CloseSessionRequest, ContentBlock,
    CreateElicitationRequest, CreateElicitationResponse, ElicitationAcceptAction,
    ElicitationAction, ElicitationCapabilities, ElicitationContentValue,
    ElicitationFormCapabilities, HttpHeader, InitializeRequest, ListSessionsRequest,
    LoadSessionRequest, McpServer, McpServerHttp, NewSessionRequest, PermissionOptionKind,
    PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, StopReason, TextContent, ToolCallStatus,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Error, LineDirection};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::{Value, json};
use tiny_http::{Header, Response, Server};

const SESSION: &str = "[session]
provider_id = \"scripted\"
model_id = \"scripted\"
";
const CREDENTIALS: &str = r#"[
    {"id":"scripted","auth_details":{"api_key":"test"}},
    {"id":"deepseek","auth_details":{"api_key":"test"}}
]"#;

const BINARY: &str = env!("CARGO_BIN_EXE_wissetty");

/// Waits long enough to cancel the command also on a slow computer
#[cfg(windows)]
const WAIT: &str = "ping -n 9 127.0.0.1";
#[cfg(not(windows))]
const WAIT: &str = "sleep 8";

/// How the user answers permission questions
#[derive(Clone, Copy)]
enum Answer {
    Choose(PermissionOptionKind),
    Unknown,
    Fail,
}

/// Directory with the data of Wissetty and the directories of the sessions
struct Setup {
    provider: Provider,
    root: PathBuf,
    answer: Answer,
    /// The values for the forms, in their order. Further forms are declined.
    form_answers: Vec<ElicitationContentValue>,
    _dir: tempfile::TempDir,
}

/// What the editor receives
#[derive(Clone, Default)]
struct Received {
    updates: Arc<Mutex<Vec<SessionUpdate>>>,
    questions: Arc<Mutex<Vec<Value>>>,
    /// The forms with questions of the agent
    forms: Arc<Mutex<Vec<Value>>>,
    stdout: Arc<Mutex<Vec<String>>>,
}

impl Setup {
    fn new(settings: &str) -> anyhow::Result<Self> {
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let root = dunce::canonicalize(dir.path())?;
        std::fs::write(
            root.join(".wissetty.toml"),
            format!(
                r#"
{settings}

{SESSION}
[retry]
max_attempts = 1

[updates]
auto_update = false

[[providers]]
id = "scripted"
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"

# Gets the reasoning level, other than the provider above
[[providers]]
id = "deepseek"
url = "{}"
models = [{{ id = "other", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
                provider.url, provider.url
            ),
        )?;
        std::fs::write(root.join(".credentials.json"), CREDENTIALS)?;
        let answer = Answer::Choose(PermissionOptionKind::AllowOnce);
        Ok(Self { provider, root, answer, form_answers: Vec::new(), _dir: dir })
    }

    fn answer(mut self, answer: Answer) -> Self {
        self.answer = answer;
        self
    }

    fn form_answers(mut self, answers: Vec<ElicitationContentValue>) -> Self {
        self.form_answers = answers;
        self
    }

    fn script(&self, replies: Vec<Reply>) {
        *self.provider.script.lock().unwrap() = replies;
    }

    /// Creates the directory of a session
    fn directory(&self, name: &str) -> PathBuf {
        let directory = self.root.join(name);
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    /// Runs `wissetty` with the arguments and without a terminal
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(arguments)
            .env("HOME", &self.root)
            .env("WISSETTY_CONFIG", &self.root)
            .env_remove("WISSETTY_ACP")
            .stdin(Stdio::null());
        command
    }

    /// Starts the agent, does `work` as its editor after the start of the
    /// connection and checks that stdout only had messages of the protocol
    async fn run<R>(
        &self,
        work: impl AsyncFnOnce(ConnectionTo<Agent>) -> Result<R, Error>,
    ) -> (R, Received) {
        self.connect(async move |connection| {
            let request = InitializeRequest::new(ProtocolVersion::V1);
            connection.send_request(request).block_task().await?;
            work(connection).await
        })
        .await
    }

    /// Like `run`, but `work` also sends the first message
    async fn connect<R>(
        &self,
        work: impl AsyncFnOnce(ConnectionTo<Agent>) -> Result<R, Error>,
    ) -> (R, Received) {
        let received = Received::default();
        let stdout = received.stdout.clone();
        let root = self.root.to_str().unwrap();
        let config = AcpAgentConfig::new(BINARY)
            .arg("acp")
            .env("HOME", root)
            .env("WISSETTY_CONFIG", root)
            .env("WISSETTY_ACP", "true")
            .env("WISSETTY_LOG", "trace");
        let agent = AcpAgent::new(config).with_debug(move |line, direction| {
            if matches!(direction, LineDirection::Stdout) {
                stdout.lock().unwrap().push(line.to_string());
            }
        });

        let (updates, questions) = (received.updates.clone(), received.questions.clone());
        let forms = received.forms.clone();
        let form_answers = self.form_answers.clone();
        let answer = self.answer;
        let connection = agent_client_protocol::Client
            .v1()
            .on_receive_notification(
                async move |notification: SessionNotification, _connection| {
                    updates.lock().unwrap().push(notification.update);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, _connection| {
                    questions
                        .lock()
                        .unwrap()
                        .push(serde_json::to_value(&request.tool_call).unwrap());
                    let id = match answer {
                        Answer::Fail => {
                            return responder.respond_with_error(Error::internal_error());
                        }
                        Answer::Unknown => "unknown".into(),
                        Answer::Choose(kind) => {
                            let mut options = request.options.into_iter();
                            options.find(|it| it.kind == kind).unwrap().option_id
                        }
                    };
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
                    ))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: CreateElicitationRequest, responder, _connection| {
                    let mut forms = forms.lock().unwrap();
                    let action = match form_answers.get(forms.len()) {
                        Some(answer) => {
                            let content = [("answer".to_string(), answer.clone())];
                            let accepted = ElicitationAcceptAction::new()
                                .content(std::collections::BTreeMap::from(content));
                            ElicitationAction::Accept(accepted)
                        }
                        None => ElicitationAction::Decline,
                    };
                    forms.push(serde_json::to_value(&request).unwrap());
                    responder.respond(CreateElicitationResponse::new(action))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, work);
        let result = tokio::time::timeout(Duration::from_secs(60), connection)
            .await
            .expect("The agent should answer in time")
            .unwrap();

        let lines = received.stdout.lock().unwrap().clone();
        let actual: Vec<_> = lines.iter().filter(|line| !is_message(line)).collect();
        assert_eq!(actual, Vec::<&String>::new());
        (result, received)
    }
}

fn is_message(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|message| message["jsonrpc"] == "2.0")
}

impl Received {
    /// One line for each update, with neighbouring parts of a text joined
    fn log(&self) -> Vec<String> {
        let mut log: Vec<String> = Vec::new();
        for update in self.updates.lock().unwrap().iter() {
            let (kind, text) = match update {
                SessionUpdate::UserMessageChunk(chunk) => ("user", block(&chunk.content)),
                SessionUpdate::AgentThoughtChunk(chunk) => ("thought", block(&chunk.content)),
                SessionUpdate::AgentMessageChunk(chunk) => ("text", block(&chunk.content)),
                SessionUpdate::ToolCall(_) => ("call", String::new()),
                SessionUpdate::ToolCallUpdate(update) => match update.fields.status {
                    Some(ToolCallStatus::Completed) => ("completed", String::new()),
                    Some(ToolCallStatus::Failed) => ("failed", String::new()),
                    _ => continue,
                },
                _ => continue,
            };
            let prefix = format!("{kind}:");
            match log.last_mut() {
                Some(last) if !text.is_empty() && last.starts_with(&prefix) => last.push_str(&text),
                _ => log.push(prefix + &text),
            }
        }
        log.iter().map(|line| line.trim().to_string()).collect()
    }

    /// The names of the commands that were announced.
    fn commands(&self) -> Vec<String> {
        let updates = self.updates.lock().unwrap();
        updates
            .iter()
            .filter_map(|update| match update {
                SessionUpdate::AvailableCommandsUpdate(update) => Some(&update.available_commands),
                _ => None,
            })
            .flatten()
            .map(|command| command.name.clone())
            .collect()
    }

    /// The updates that end a tool call, as JSON
    fn results(&self) -> String {
        let updates = self.updates.lock().unwrap();
        let ends = updates.iter().filter(|update| {
            matches!(update, SessionUpdate::ToolCallUpdate(update) if update.fields.status.is_some())
        });
        serde_json::to_string(&ends.collect::<Vec<_>>()).unwrap()
    }
}

fn to_strings<const N: usize>(texts: [&str; N]) -> Vec<String> {
    texts.map(str::to_string).to_vec()
}

fn block(content: &ContentBlock) -> String {
    match content {
        ContentBlock::Text(text) => text.text.clone(),
        other => format!("{other:?}"),
    }
}

async fn open(connection: &ConnectionTo<Agent>, cwd: &Path) -> Result<SessionId, Error> {
    let request = NewSessionRequest::new(cwd);
    let response = connection.send_request(request).block_task().await?;
    Ok(response.session_id)
}

fn prompt_request(session: &SessionId, text: &str) -> PromptRequest {
    let text = ContentBlock::Text(TextContent::new(text));
    PromptRequest::new(session.clone(), vec![text])
}

async fn prompt(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    text: &str,
) -> Result<StopReason, Error> {
    let request = prompt_request(session, text);
    let response = connection.send_request(request).block_task().await?;
    Ok(response.stop_reason)
}

/// Chooses a value and returns the chosen values of all options
async fn choose(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    option: &'static str,
    value: &str,
) -> Result<Vec<Value>, Error> {
    let request = SetSessionConfigOptionRequest::new(session.clone(), option, value);
    let response = connection.send_request(request).block_task().await?;
    let options = response.config_options.iter();
    Ok(options
        .map(|option| serde_json::to_value(option).unwrap()["currentValue"].clone())
        .collect())
}

fn shell(command: &str) -> Reply {
    Reply::Calls(vec![(
        "shell",
        json!({ "command": command, "description": "Works" }),
    )])
}

async fn wait_for(path: &Path) {
    let exists = async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), exists)
        .await
        .expect("The command should start");
}

/// Returns the files below `directory` that contain `text`
fn files_with(directory: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_with(&path, text));
        } else if std::fs::read(&path)
            .unwrap()
            .windows(text.len())
            .any(|part| part == text.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

/// Starts an MCP server over HTTP with one tool that refuses requests without
/// the header `X-Key: {key}`
fn mcp_server(key: &'static str) -> String {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", server.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let has_key = request
                .headers()
                .iter()
                .any(|header| header.field.equiv("X-Key") && header.value.as_str() == key);
            let message: Value = serde_json::from_reader(request.as_reader()).unwrap_or_default();
            let result = match message["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": message["params"]["protocolVersion"],
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "test", "version": "1" },
                }),
                Some("tools/list") => json!({
                    "tools": [{ "name": "greet", "inputSchema": { "type": "object" } }],
                }),
                Some("tools/call") => json!({
                    "content": [{ "type": "text", "text": "hello from the server" }],
                }),
                _ => Value::Null,
            };
            let (status, body) = match message.get("id") {
                _ if !has_key => (403, String::new()),
                None if message.is_null() => (405, String::new()),
                None => (202, String::new()),
                Some(id) => (
                    200,
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
                ),
            };
            let header = Header::from_bytes("Content-Type", "application/json").unwrap();
            let response = Response::from_string(body)
                .with_status_code(status)
                .with_header(header);
            let _ = request.respond(response);
        }
    });
    url
}

#[test]
fn test_experiment_is_off_by_default() {
    let fixture = Setup::new("").unwrap();

    let actual = [&["acp"][..], &["acp", "login"]].map(|arguments| {
        let output = fixture.command(arguments).output().unwrap();
        let explanation = String::from_utf8(output.stderr).unwrap();
        (
            output.status.code(),
            output.stdout,
            explanation.contains("WISSETTY_ACP=true"),
        )
    });
    let expected = [(Some(1), Vec::new(), true), (Some(1), Vec::new(), true)];
    assert_eq!(actual, expected);
}

#[test]
fn test_login_fails_without_a_terminal() {
    let fixture = Setup::new("").unwrap();
    let files = || {
        [".wissetty.toml", ".credentials.json"]
            .map(|name| std::fs::read_to_string(fixture.root.join(name)).unwrap())
    };
    let before = files();

    let output = fixture
        .command(&["acp", "login"])
        .env("WISSETTY_ACP", "true")
        .output()
        .unwrap();

    let explanation = String::from_utf8(output.stderr).unwrap();
    let actual = (
        output.status.code(),
        explanation.contains("needs a terminal"),
        files(),
    );
    let expected = (Some(1), true, before);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_sign_in_is_offered_only_to_an_editor_with_a_terminal() {
    let fixture = Setup::new("").unwrap();
    std::fs::remove_file(fixture.root.join(".wissetty.toml")).unwrap();
    std::fs::remove_file(fixture.root.join(".credentials.json")).unwrap();

    let mut actual = Vec::new();
    for has_terminal in [true, false] {
        let auth = AuthCapabilities::new().terminal(has_terminal);
        let request = InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(ClientCapabilities::new().auth(auth));
        let (response, _) = fixture
            .connect(async |connection| connection.send_request(request).block_task().await)
            .await;
        actual.push(serde_json::to_value(response.auth_methods).unwrap());
    }

    let expected = vec![
        json!([{
            "type": "terminal",
            "id": "login",
            "name": "Sign in to Wissetty",
            "description": "Choose a provider and a model in a terminal",
            "args": ["login"],
            "env": { "WISSETTY_ACP": "true" },
        }]),
        json!([]),
    ];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_session_without_a_login_asks_for_it() {
    let fixture = Setup::new("").unwrap();
    fixture.script(vec![Reply::Text("The answer")]);
    let work = fixture.directory("work");
    let settings = fixture.root.join(".wissetty.toml");
    let credentials = fixture.root.join(".credentials.json");
    let complete = std::fs::read_to_string(&settings).unwrap();
    std::fs::write(&settings, complete.replace(SESSION, "")).unwrap();
    std::fs::remove_file(&credentials).unwrap();

    let ((errors, reason), received) = fixture
        .run(async |connection| {
            let no_session = open(&connection, &work).await.unwrap_err();
            std::fs::write(&settings, &complete).unwrap();
            let no_credentials = open(&connection, &work).await.unwrap_err();
            std::fs::write(&credentials, "damaged").unwrap();
            let damaged = open(&connection, &work).await.unwrap_err();
            std::fs::write(&credentials, CREDENTIALS).unwrap();
            let session = open(&connection, &work).await?;
            let reason = prompt(&connection, &session, "Hello").await?;
            Ok(([no_session, no_credentials, damaged], reason))
        })
        .await;

    let actual = (
        errors.map(|error| (error.code, error.message.contains("wissetty acp login"))),
        reason,
        received.log(),
    );
    let expected = (
        [
            (Error::auth_required().code, true),
            (Error::auth_required().code, true),
            (Error::internal_error().code, false),
        ],
        StopReason::EndTurn,
        to_strings(["text:The answer"]),
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_initialize_offers_only_what_works() {
    let fixture = Setup::new("").unwrap();

    let (response, _) = fixture
        .run(async |connection| {
            let request = InitializeRequest::new(ProtocolVersion::V1);
            connection.send_request(request).block_task().await
        })
        .await;

    let capabilities = serde_json::to_value(&response.agent_capabilities).unwrap();
    let actual = (
        response.agent_info.unwrap().name,
        capabilities["loadSession"].clone(),
        capabilities["mcpCapabilities"]["http"].clone(),
        capabilities["mcpCapabilities"]["sse"].clone(),
        capabilities["promptCapabilities"]["image"].clone(),
        capabilities["sessionCapabilities"]["close"].is_object(),
        capabilities["sessionCapabilities"]["list"].is_object(),
    );
    let expected = (
        "wissetty".to_string(),
        json!(true),
        json!(true),
        json!(false),
        json!(false),
        true,
        true,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_choices_apply_to_one_session() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    let config = || std::fs::read_to_string(fixture.root.join(".wissetty.toml")).unwrap();
    let config_before = config();
    fixture.script(vec![Reply::Text("One"), Reply::Text("Two")]);

    let ((values, unknown), _) = fixture
        .run(async |connection| {
            let first = open(&connection, &work).await?;
            let second = open(&connection, &work).await?;
            choose(&connection, &first, "agent", "sage").await?;
            choose(&connection, &first, "reasoning", "high").await?;
            let values = choose(&connection, &first, "model", "deepseek/other").await?;
            let unknown = choose(&connection, &first, "model", "deepseek/else").await;
            prompt(&connection, &first, "First").await?;
            prompt(&connection, &second, "Second").await?;
            Ok((values, unknown.unwrap_err().code))
        })
        .await;

    let actual = (
        values,
        unknown,
        fixture.provider.models.lock().unwrap().clone(),
        config(),
    );
    let expected = (
        vec![json!("sage"), json!("deepseek/other"), json!("high")],
        Error::invalid_params().code,
        vec![
            ("other".to_string(), Some("high".to_string())),
            ("scripted".to_string(), None),
        ],
        config_before,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_choice_during_a_turn_waits_for_the_next_prompt() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    let marker = work.join("started");
    fixture.script(vec![
        shell(&format!("echo 1 > started && {WAIT}")),
        Reply::Text("One"),
        Reply::Text("Two"),
    ]);

    fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            let turn = connection.send_request(prompt_request(&session, "First"));
            wait_for(&marker).await;
            choose(&connection, &session, "model", "deepseek/other").await?;
            turn.block_task().await?;
            prompt(&connection, &session, "Second").await
        })
        .await;

    let models = fixture.provider.models.lock().unwrap().clone();
    let actual: Vec<_> = models.into_iter().map(|(model, _)| model).collect();
    let expected = to_strings(["scripted", "scripted", "other"]);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_saved_conversations_are_listed() {
    let fixture = Setup::new("").unwrap();
    let directories = ["one", "two", "gone"].map(|name| fixture.directory(name));
    for directory in &directories {
        fixture.script(vec![Reply::Text("Done")]);
        let name = directory.file_name().unwrap().to_str().unwrap();
        let mut command = fixture.command(&["-p", name]);
        assert!(command.current_dir(directory).status().unwrap().success());
    }
    std::fs::remove_dir_all(&directories[2]).unwrap();
    // The list needs no login
    std::fs::remove_file(fixture.root.join(".credentials.json")).unwrap();

    let (lists, _) = fixture
        .run(async |connection| {
            let mut lists = Vec::new();
            for cwd in [Some(directories[0].clone()), None] {
                let request = ListSessionsRequest::new().cwd(cwd);
                lists.push(connection.send_request(request).block_task().await?);
            }
            Ok(lists)
        })
        .await;

    let actual: Vec<Vec<_>> = lists
        .into_iter()
        .map(|list| {
            let sessions = list.sessions.into_iter();
            sessions
                .map(|it| (it.cwd, it.title.is_some(), it.updated_at.is_some()))
                .collect()
        })
        .collect();
    let [one, two, _] = directories;
    let one = (one, true, true);
    let expected = vec![vec![one.clone()], vec![(two, true, true), one]];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_loaded_conversation_shows_all_and_continues() {
    let fixture = Setup::new("[compact]\nretention_window = 1").unwrap();
    let work = fixture.directory("work");
    let terminal = |arguments: &[&str]| {
        let mut command = fixture.command(arguments);
        let output = command.current_dir(&work).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let id = terminal(&["conversation", "new"]).trim().to_string();
    for (text, replies) in [
        ("First", vec![shell("echo printed"), Reply::Text("One")]),
        ("Second", vec![Reply::Text("Two")]),
        ("Third", vec![Reply::Text("Three")]),
    ] {
        fixture.script(replies);
        terminal(&["--conversation-id", &id, "-p", text]);
        terminal(&["conversation", "compact", &id]);
    }

    fixture.script(vec![Reply::Text("Four")]);
    fixture.provider.take_requests();
    let (options, received) = fixture
        .run(async |connection| {
            let request = LoadSessionRequest::new(id.clone(), &work);
            let response = connection.send_request(request).block_task().await?;
            prompt(&connection, &id.clone().into(), "Fourth").await?;
            Ok(response.config_options.map(|options| options.len()))
        })
        .await;
    let in_editor = json!(fixture.provider.take_requests()).to_string();

    fixture.script(vec![Reply::Text("Five")]);
    terminal(&["--conversation-id", &id, "-p", "Fifth"]);
    let in_terminal = json!(fixture.provider.take_requests()).to_string();

    let actual = (
        options,
        received.commands(),
        received.log(),
        received.results().contains("printed"),
        in_editor.contains("summary of our earlier work") && !in_editor.contains("\"One\""),
        in_editor.contains("First") && in_editor.contains("Fourth"),
        in_terminal.contains("Fourth") && in_terminal.contains("Fifth"),
    );
    let expected = (
        Some(3),
        to_strings(["compact"]),
        to_strings([
            "user:First",
            "call:",
            "completed:",
            "text:One",
            "user:Second",
            "text:Two",
            "user:Third",
            // The editor shows the new prompt itself
            "text:ThreeFour",
        ]),
        true,
        true,
        true,
        true,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_unknown_conversation_is_not_loaded() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");

    let (actual, _) = fixture
        .run(async |connection| {
            let mut codes = Vec::new();
            for id in ["no-id", "00000000-0000-4000-8000-000000000000"] {
                let request = LoadSessionRequest::new(id, &work);
                let result = connection.send_request(request).block_task().await;
                codes.push(result.err().map(|error| error.code));
            }
            Ok(codes)
        })
        .await;
    let expected = vec![Some(Error::new(-32002, "").code); 2];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_updates_arrive_before_the_turn_ends() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    // `sort` would read the messages of the editor if it got the stdin
    fixture.script(vec![
        shell("echo printed && sort"),
        Reply::Reasoning("A thought", "The answer"),
    ]);

    let (reason, received) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            prompt(&connection, &session, "Print a word").await
        })
        .await;

    let last_line = received.stdout.lock().unwrap().last().cloned().unwrap();
    let actual = (
        reason,
        received.log(),
        received.results().contains("printed"),
        last_line.contains("stopReason"),
    );
    let expected = (
        StopReason::EndTurn,
        to_strings([
            "call:",
            "completed:",
            "thought:A thought",
            "text:The answer",
        ]),
        true,
        true,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_tool_layout_changes_nothing_for_an_editor() {
    let mut actual = Vec::new();
    for settings in ["tool_layout = true", "tool_layout = false"] {
        let fixture = Setup::new(settings).unwrap();
        let work = fixture.directory("work");
        std::fs::write(work.join("hits.txt"), "hit\n".repeat(10)).unwrap();
        let search = json!({ "pattern": "hit", "output_mode": "content", "-n": true });
        fixture.script(vec![
            Reply::Calls(vec![("fs_search", search)]),
            shell("exit 3"),
            Reply::Text("Done"),
        ]);

        let (_, received) = fixture
            .run(async |connection| {
                let session = open(&connection, &work).await?;
                prompt(&connection, &session, "Search").await
            })
            .await;

        let has_last_hit = received.results().contains("hits.txt:10:");
        actual.push((received.log(), has_last_hit));
    }

    let log = to_strings(["call:", "completed:", "call:", "completed:", "text:Done"]);
    let expected = vec![(log.clone(), true), (log, true)];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_sessions_work_in_their_own_directories() {
    let fixture = Setup::new("").unwrap();
    let directories = [fixture.directory("one"), fixture.directory("two")];
    fixture.script(vec![
        shell("echo first > one.txt"),
        Reply::Text("Done"),
        shell("echo second > two.txt"),
        Reply::Text("Done"),
    ]);

    fixture
        .run(async |connection| {
            let first = open(&connection, &directories[0]).await?;
            let second = open(&connection, &directories[1]).await?;
            prompt(&connection, &first, "Write").await?;
            prompt(&connection, &second, "Write").await
        })
        .await;

    let actual = directories
        .map(|directory| ["one.txt", "two.txt"].map(|name| directory.join(name).exists()));
    let expected = [[true, false], [false, true]];
    assert_eq!(actual, expected);
}

/// Runs a command that needs a permission. Returns whether it ran, whether the
/// question showed all of it, and what the editor got
async fn run_with_answer(answer: Answer) -> (bool, bool, Vec<String>) {
    let fixture = Setup::new("restricted = true").unwrap().answer(answer);
    let work = fixture.directory("work");
    let command = format!("echo {} && echo created > created.txt", "long ".repeat(100));
    fixture.script(vec![
        Reply::Calls(vec![(
            "shell",
            json!({ "command": command, "description": "Works" }),
        )]),
        Reply::Text("Done"),
    ]);

    let (_, received) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            prompt(&connection, &session, "Create a file").await
        })
        .await;

    let questions = received.questions.lock().unwrap().clone();
    let shows_command = questions
        .iter()
        .all(|question| question["content"].to_string().contains(&command));
    // The first question also creates the file of the rules, in a random
    // directory
    let mut log = received.log();
    log.retain(|line| !line.contains("permissions.yaml"));
    (
        work.join("created.txt").exists(),
        questions.len() == 1 && shows_command,
        log,
    )
}

#[tokio::test]
async fn test_accepted_command_runs() {
    let fixture = Answer::Choose(PermissionOptionKind::AllowOnce);
    let actual = run_with_answer(fixture).await;
    let expected = (true, true, to_strings(["call:", "completed:", "text:Done"]));
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_command_without_permission_does_not_run() {
    let fixture = [
        Answer::Choose(PermissionOptionKind::RejectOnce),
        Answer::Unknown,
        Answer::Fail,
    ];
    for answer in fixture {
        let actual = run_with_answer(answer).await;
        let expected = (false, true, to_strings(["call:", "failed:", "text:Done"]));
        assert_eq!(actual, expected);
    }
}

#[tokio::test]
async fn test_cancel_stops_the_command_and_keeps_the_conversation() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    fixture.script(vec![shell(&format!(
        "echo started > started.txt && {WAIT} && echo late > late.txt"
    ))]);

    let ((refused, reason, continued), _) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            let running = connection.send_request(prompt_request(&session, "The first prompt"));
            wait_for(&work.join("started.txt")).await;
            let refused = prompt(&connection, &session, "Too early").await;
            connection.send_notification(CancelNotification::new(session.clone()))?;
            let reason = running.block_task().await?.stop_reason;

            fixture.script(vec![Reply::Text("Continued")]);
            let continued = prompt(&connection, &session, "The second prompt").await?;
            // Longer than the command would have needed
            tokio::time::sleep(Duration::from_secs(9)).await;
            Ok((refused, reason, continued))
        })
        .await;

    let requests = fixture.provider.take_requests();
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    let actual = (
        refused.unwrap_err().message,
        reason,
        continued,
        ["The first prompt", "Too early", "The second prompt"].map(|text| last.contains(text)),
        work.join("late.txt").exists(),
    );
    let expected = (
        "The session already works on a prompt".to_string(),
        StopReason::Cancelled,
        StopReason::EndTurn,
        [true, false, true],
        false,
    );
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_cancel_directly_after_a_prompt() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    // The request of the cancelled turn may still take a reply
    fixture.script(vec![Reply::Text("Answer"), Reply::Text("Answer")]);

    let (actual, _) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            let running = connection.send_request(prompt_request(&session, "Work"));
            connection.send_notification(CancelNotification::new(session.clone()))?;
            let cancelled = running.block_task().await?.stop_reason;
            let continued = prompt(&connection, &session, "Continue").await?;
            Ok([cancelled, continued])
        })
        .await;

    let expected = [StopReason::Cancelled, StopReason::EndTurn];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_closed_session_refuses_prompts() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");

    let (actual, _) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            let request = CloseSessionRequest::new(session.clone());
            connection.send_request(request).block_task().await?;
            Ok(prompt(&connection, &session, "Work").await.is_err())
        })
        .await;

    let expected = true;
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_mcp_server_of_the_editor_works_and_is_not_stored() {
    const KEY: &str = "secret-of-the-editor";
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    let url = mcp_server(KEY);
    fixture.script(vec![
        Reply::Calls(vec![("mcp_editor_tool_greet", json!({}))]),
        Reply::Text("Done"),
    ]);

    let (_, received) = fixture
        .run(async |connection| {
            let server = McpServerHttp::new("editor", url.clone())
                .headers(vec![HttpHeader::new("X-Key", KEY)]);
            let request = NewSessionRequest::new(&work).mcp_servers(vec![McpServer::Http(server)]);
            let response = connection.send_request(request).block_task().await?;
            prompt(&connection, &response.session_id, "Greet").await
        })
        .await;

    let has_log = std::fs::read_dir(fixture.root.join("logs"))
        .unwrap()
        .count()
        > 0;
    let actual = (
        received.results().contains("hello from the server"),
        has_log,
        files_with(&fixture.root, KEY),
        files_with(&fixture.root, &url),
    );
    let expected = (true, true, Vec::new(), Vec::new());
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_edits_arrive_as_diffs_and_the_task_list_as_plan() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    let file = work.join("notes.txt");
    let todos = |status: &str| {
        let todo = json!({ "content": "Write the notes", "status": status });
        Reply::Calls(vec![("todo_write", json!({ "todos": [todo] }))])
    };
    fixture.script(vec![
        todos("in_progress"),
        Reply::Calls(vec![(
            "write",
            json!({ "file_path": file, "content": "one\ntwo\n" }),
        )]),
        Reply::Calls(vec![("read", json!({ "file_path": file }))]),
        Reply::Calls(vec![(
            "patch",
            json!({ "file_path": file, "old_string": "two", "new_string": "three" }),
        )]),
        todos("completed"),
        Reply::Text("Done"),
    ]);

    let (_, received) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            prompt(&connection, &session, "Write notes").await
        })
        .await;

    let updates = received.updates.lock().unwrap();
    let actual: Vec<_> = updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::Plan(plan) => Some(serde_json::to_value(&plan.entries).unwrap()),
            SessionUpdate::ToolCallUpdate(update) => {
                let content = serde_json::to_value(update.fields.content.as_ref()?).unwrap();
                (content[0]["type"] == "diff").then_some(content)
            }
            _ => None,
        })
        .collect();
    let plan = |status: &str| json!([{ "content": "Write the notes", "priority": "medium", "status": status }]);
    // A new file gets the line endings of the system
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    let lines = |lines: [&str; 2]| lines.map(|line| format!("{line}{end}")).concat();
    let expected = vec![
        plan("in_progress"),
        json!([{ "type": "diff", "path": file, "newText": lines(["one", "two"]) }]),
        json!([{
            "type": "diff",
            "path": file,
            "oldText": lines(["one", "two"]),
            "newText": lines(["one", "three"]),
        }]),
        plan("completed"),
    ];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_commands_are_announced_and_run() {
    let fixture = Setup::new("").unwrap();
    let work = fixture.directory("work");
    let commands = work.join(".wissetty/commands");
    std::fs::create_dir_all(&commands).unwrap();
    std::fs::write(
        commands.join("review.md"),
        "---\nname: review\ndescription: Review the code\n---\nFind the mistakes",
    )
    .unwrap();
    fixture.script(vec![Reply::Text("None"), Reply::Text("None")]);

    let (_, received) = fixture
        .run(async |connection| {
            let session = open(&connection, &work).await?;
            // The first one finds no context yet
            for text in [
                "/compact",
                "/review in src",
                "/etc/hosts is wrong",
                "/compact",
            ] {
                prompt(&connection, &session, text).await?;
            }
            Ok(())
        })
        .await;

    let requests = fixture.provider.take_requests();
    let prompts = requests.iter().map(|messages| {
        let last = messages.iter().rfind(|message| message["role"] == "user");
        last.unwrap()["content"].to_string()
    });
    let expected_parts = ["Find the mistakes\\n\\nin src", "/etc/hosts is wrong"];
    let actual = (
        received.commands(),
        prompts
            .zip(expected_parts)
            .map(|(prompt, part)| prompt.contains(part))
            .collect::<Vec<_>>(),
        received.log(),
    );
    let compacted = "Context size reduced by 0.0% (tokens), 0.0% (messages)";
    let expected = (
        to_strings(["compact", "review"]),
        vec![true, true],
        to_strings([&format!("text:{compacted}NoneNone{compacted}")]),
    );
    assert_eq!(actual, expected);
}

/// Lets the agent ask a question with two options. Returns the forms of the
/// editor and what the model got as the answer
async fn ask_user(answers: &[&str], capabilities: ClientCapabilities) -> (Vec<Value>, String) {
    let answers = answers.iter().map(|it| it.to_string().into()).collect();
    let fixture = Setup::new("ask_user = true").unwrap().form_answers(answers);
    let work = fixture.directory("work");
    fixture.script(vec![
        Reply::Calls(vec![(
            "ask_user",
            json!({
                "question": "Which color?",
                "options": [{ "label": "Red" }, { "label": "Blue" }],
            }),
        )]),
        Reply::Text("Done"),
    ]);

    let (_, received) = fixture
        .connect(async |connection| {
            let request =
                InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities);
            connection.send_request(request).block_task().await?;
            let session = open(&connection, &work).await?;
            prompt(&connection, &session, "Paint it").await
        })
        .await;

    let forms = received.forms.lock().unwrap().clone();
    (forms, received.results())
}

fn with_forms() -> ClientCapabilities {
    let form = ElicitationFormCapabilities::new();
    ClientCapabilities::new().elicitation(ElicitationCapabilities::new().form(form))
}

#[tokio::test]
async fn test_question_of_the_agent_is_a_form() {
    let mut actual = Vec::new();
    for answers in [vec!["1"], vec!["2", "Green"], vec![]] {
        let (forms, result) = ask_user(&answers, with_forms()).await;
        let has = ["Blue", "Green"].map(|answer| result.contains(answer));
        let forms: Vec<_> = forms
            .iter()
            .map(|form| {
                let field = &form["requestedSchema"]["properties"]["answer"];
                assert!(form["sessionId"].is_string() && form["toolCallId"].is_string());
                json!([form["mode"], form["message"], field["oneOf"]])
            })
            .collect();
        actual.push((forms, has));
    }

    let choice = json!(["form", "Which color?", [
        { "const": "0", "title": "Red" },
        { "const": "1", "title": "Blue" },
        { "const": "2", "title": "Type your own answer…" },
    ]]);
    let text = json!(["form", "Which color?", null]);
    let expected = vec![
        (vec![choice.clone()], [true, false]),
        (vec![choice.clone(), text], [false, true]),
        (vec![choice], [false, false]),
    ];
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn test_editor_without_forms_gets_no_question() {
    let (forms, result) = ask_user(&["1"], ClientCapabilities::new()).await;
    let actual = (forms, result.contains("nobody_can_answer"));
    let expected = (Vec::<Value>::new(), true);
    assert_eq!(actual, expected);
}
