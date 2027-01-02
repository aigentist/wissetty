//! Conversions between the types of the protocol and those of the domain.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    AvailableCommand, AvailableCommandInput, AvailableCommandsUpdate, ContentBlock, Diff,
    ElicitationAction, ElicitationContentValue, ElicitationSchema, EnumOption, McpServer,
    MultiSelectPropertySchema, PermissionOption, PermissionOptionId, PermissionOptionKind, Plan,
    PlanEntry, PlanEntryPriority, PlanEntryStatus, ResourceLink, StringPropertySchema, ToolCall,
    ToolCallContent, ToolCallStatus, ToolKind, UnstructuredCommandInput,
};
use forge_api::{ClientAnswer, QuestionKind};
use forge_domain::{
    Command, Error as DomainError, FileChange, FileTag, McpConfig, McpServerConfig,
    PermissionOperation, PermissionQuestion, PolicyPermission, ServerName, TitleFormat, Todo,
    TodoStatus, ToolCallFull, ToolCatalog, escape_invisible,
};
use url::Url;

use crate::session::COMPACT;

/// Name of the only field in the form of a question.
const ANSWER: &str = "answer";

/// Converts the prompt of a client to the text of a user message. A link to a
/// file becomes a file tag, so its content is attached.
///
/// # Errors
/// Returns an error if the prompt is empty or has content that this agent does
/// not offer in its capabilities.
pub fn prompt_text(blocks: &[ContentBlock]) -> Result<String, Error> {
    let mut text = String::new();
    let mut is_after_text = false;
    for block in blocks {
        match block {
            ContentBlock::Text(block) => {
                if is_after_text {
                    text.push('\n');
                }
                text.push_str(&block.text);
                is_after_text = true;
            }
            ContentBlock::ResourceLink(link) => {
                // Also keeps an `@` at the end of the text from forming a tag
                if text.ends_with(|ch: char| !ch.is_whitespace()) {
                    text.push(' ');
                }
                text.push_str(&link_text(link));
                is_after_text = false;
            }
            _ => {
                return Err(invalid_params(
                    "Only text and resource links are supported in a prompt",
                ));
            }
        }
    }
    if text.trim().is_empty() {
        return Err(invalid_params("The prompt is empty"));
    }
    Ok(text)
}

fn link_text(link: &ResourceLink) -> String {
    let path = Url::parse(&link.uri)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok());
    path.as_deref().and_then(file_tag).unwrap_or_else(|| {
        // The name and the address come from outside and must not attach files
        format!("{} ({})", link.name, link.uri).replace("@[", "%40[")
    })
}

/// Returns the tag that attaches a file, or none if its path cannot be written
/// in a tag.
fn file_tag(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let tag = format!("@[{path}]");
    let (rest, parsed) = FileTag::parse(&tag).ok()?;
    let is_same =
        rest.is_empty() && parsed.path == path && parsed.loc.is_none() && parsed.symbol.is_none();
    is_same.then_some(tag)
}

/// Converts the MCP servers of a client.
///
/// # Errors
/// Returns an error if a server uses a transport that this agent does not
/// offer in its capabilities.
pub fn mcp_config(servers: Vec<McpServer>) -> Result<McpConfig, Error> {
    let servers = servers
        .into_iter()
        .map(|server| match server {
            McpServer::Stdio(server) => {
                let env = server.env.into_iter().map(|env| (env.name, env.value));
                let command = server.command.to_string_lossy();
                let config = McpServerConfig::new_stdio(command, server.args, Some(env.collect()));
                Ok((ServerName::from(server.name), config))
            }
            McpServer::Http(server) => {
                let headers: BTreeMap<_, _> = server
                    .headers
                    .into_iter()
                    .map(|header| (header.name, header.value))
                    .collect();
                let mut config = McpServerConfig::new_http(server.url);
                if let McpServerConfig::Http(http) = &mut config {
                    http.headers = headers;
                }
                Ok((ServerName::from(server.name), config))
            }
            _ => Err(invalid_params(
                "Only MCP servers with the transports stdio and HTTP are supported",
            )),
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(McpConfig::from(servers))
}

/// Converts the call of a tool that starts now.
///
/// # Arguments
/// * `id` - Identifies the call for the client
/// * `call` - The call as the model has written it
pub fn tool_call(id: impl Into<String>, call: &ToolCallFull) -> ToolCall {
    ToolCall::new(id.into(), call.name.as_str())
        .kind(tool_kind(call))
        .status(ToolCallStatus::InProgress)
        .raw_input(call.arguments.parse().ok())
}

fn tool_kind(call: &ToolCallFull) -> ToolKind {
    match ToolCatalog::try_from(call.clone()) {
        Ok(ToolCatalog::Read(_)) => ToolKind::Read,
        Ok(
            ToolCatalog::Write(_)
            | ToolCatalog::Patch(_)
            | ToolCatalog::MultiPatch(_)
            | ToolCatalog::Undo(_),
        ) => ToolKind::Edit,
        Ok(ToolCatalog::Remove(_)) => ToolKind::Delete,
        Ok(ToolCatalog::FsSearch(_)) => ToolKind::Search,
        Ok(ToolCatalog::Shell(_)) => ToolKind::Execute,
        Ok(ToolCatalog::Fetch(_)) => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

/// Returns a title on one line, without terminal codes.
pub fn title_text(title: &TitleFormat) -> String {
    let text = match &title.sub_title {
        Some(sub_title) => format!("{} {sub_title}", title.title),
        None => title.title.clone(),
    };
    plain_text(&text).replace('\n', " ")
}

/// Removes the codes that only a terminal understands.
pub fn plain_text(text: &str) -> String {
    console::strip_ansi_codes(text).into_owned()
}

/// Shows a text exactly as it is, also when it contains Markdown.
pub fn code_block(text: &str) -> ToolCallContent {
    let longest = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let text = text.trim_end_matches('\n');
    ToolCallContent::from(format!("{fence}\n{text}\n{fence}"))
}

/// Shows a changed file as a diff, with the syntax errors below it. A deleted
/// file has an empty new text, because version 1 of the protocol has no other
/// form for it.
pub fn change_content(change: &FileChange) -> Vec<ToolCallContent> {
    let diff = Diff::new(
        change.path.clone(),
        change.after.clone().unwrap_or_default(),
    )
    .old_text(change.before.clone());
    let errors: Vec<_> = change
        .errors
        .iter()
        .map(|error| format!("{}:{} {}", error.line, error.column, error.message))
        .collect();
    let errors =
        (!errors.is_empty()).then(|| code_block(&format!("Syntax errors:\n{}", errors.join("\n"))));
    std::iter::once(diff.into()).chain(errors).collect()
}

/// Converts the task list of the agent. It has no priorities, so all tasks
/// have the same.
pub fn plan(todos: &[Todo]) -> Plan {
    let entries = todos.iter().filter_map(|todo| {
        let status = match todo.status {
            TodoStatus::Pending => PlanEntryStatus::Pending,
            TodoStatus::InProgress => PlanEntryStatus::InProgress,
            TodoStatus::Completed => PlanEntryStatus::Completed,
            TodoStatus::Cancelled => return None,
        };
        Some(PlanEntry::new(
            todo.content.clone(),
            PlanEntryPriority::Medium,
            status,
        ))
    });
    Plan::new(entries.collect())
}

/// Lists the commands that the user can start with a prompt. A name with a
/// space cannot be told apart from the text after it.
///
/// # Arguments
/// * `custom` - The custom commands, in any order
pub fn available_commands(mut custom: Vec<Command>) -> AvailableCommandsUpdate {
    custom.retain(|command| command.name != COMPACT && !command.name.contains(char::is_whitespace));
    custom.sort_by(|a, b| a.name.cmp(&b.name));
    let compact = AvailableCommand::new(COMPACT, "Shorten the conversation to free up context");
    let custom = custom.into_iter().map(|command| {
        let input = UnstructuredCommandInput::new("additional text (optional)");
        AvailableCommand::new(command.name, command.description)
            .input(AvailableCommandInput::Unstructured(input))
    });
    AvailableCommandsUpdate::new(std::iter::once(compact).chain(custom).collect())
}

/// Returns the question about an operation on one line. Hidden characters are
/// visible in it.
pub fn question_title(message: &str) -> String {
    escape_invisible(message).replace('\n', "\\n")
}

/// Shows the complete operation of a permission question. Nothing is removed,
/// and hidden characters are visible.
pub fn operation_content(operation: &PermissionOperation) -> Vec<ToolCallContent> {
    let (subject, cwd) = match operation {
        PermissionOperation::Write { path, cwd, .. }
        | PermissionOperation::Read { path, cwd, .. } => (path_text(path), cwd),
        // Only a command can have several lines
        PermissionOperation::Execute { command, cwd } => (escape_invisible(command), cwd),
        PermissionOperation::Fetch { url, cwd, .. } => (question_title(url), cwd),
        PermissionOperation::Mcp { tool, cwd } => (question_title(tool), cwd),
    };
    let directory = format!("Directory: {}", path_text(cwd));
    vec![code_block(&subject), code_block(&directory)]
}

/// Shows a path on one line, different for every path.
pub fn path_text(path: &Path) -> String {
    let path = path.display().to_string();
    // On Windows a backslash separates directories, and names have no control
    // characters
    let path = if cfg!(windows) {
        path
    } else {
        path.replace('\\', r"\\")
    };
    question_title(&path)
}

/// Returns the answers that the user can choose for a permission question.
pub fn permission_options(question: &PermissionQuestion) -> Vec<PermissionOption> {
    let answers = question.answers();
    [
        (PolicyPermission::Accept, PermissionOptionKind::AllowOnce),
        (
            PolicyPermission::AcceptAndRemember,
            PermissionOptionKind::AllowAlways,
        ),
        (PolicyPermission::Reject, PermissionOptionKind::RejectOnce),
    ]
    .into_iter()
    .filter(|(answer, _)| answers.contains(answer))
    .map(|(answer, kind)| PermissionOption::new(answer.to_string(), answer.to_string(), kind))
    .collect()
}

/// Converts the choice of the user. Everything that is not a known option
/// rejects the operation.
pub fn permission_answer(choice: Option<&PermissionOptionId>) -> PolicyPermission {
    choice
        .and_then(|id| PolicyPermission::from_str(&id.0).ok())
        .unwrap_or(PolicyPermission::Reject)
}

/// Creates the form for a question of the agent. The values of its choices are
/// the positions of the rows, because two rows can have the same text.
pub fn question_form(kind: &QuestionKind) -> ElicitationSchema {
    let options = |rows: &[String]| {
        let rows = rows.iter().enumerate();
        rows.map(|(position, row)| EnumOption::new(position.to_string(), row))
            .collect::<Vec<_>>()
    };
    let form = ElicitationSchema::new();
    match kind {
        QuestionKind::Text => {
            form.property(ANSWER, StringPropertySchema::new().title("Answer"), true)
        }
        QuestionKind::One(rows) => {
            let field = StringPropertySchema::new()
                .title("Answer")
                .one_of(options(rows));
            form.property(ANSWER, field, true)
        }
        QuestionKind::Many(rows) => {
            let field = MultiSelectPropertySchema::titled(options(rows)).title("Answer");
            form.property(ANSWER, field, true)
        }
    }
}

/// Reads the answer from the form. Returns none if the user did not answer or
/// if the answer does not fit the form.
pub fn question_answer(kind: &QuestionKind, action: ElicitationAction) -> Option<ClientAnswer> {
    let ElicitationAction::Accept(accepted) = action else {
        return None;
    };
    let rows = |values: Vec<String>| {
        let rows = values.iter().map(|value| value.parse().ok());
        rows.collect::<Option<Vec<usize>>>().map(ClientAnswer::Rows)
    };
    match (kind, accepted.content?.remove(ANSWER)?) {
        (QuestionKind::Text, ElicitationContentValue::String(text)) => {
            Some(ClientAnswer::Text(text))
        }
        (QuestionKind::One(_), ElicitationContentValue::String(value)) => rows(vec![value]),
        (QuestionKind::Many(_), ElicitationContentValue::StringArray(values)) => rows(values),
        _ => None,
    }
}

/// Creates the error for a request with wrong parameters.
pub fn invalid_params(message: &str) -> Error {
    let mut error = Error::invalid_params();
    error.message = message.to_string();
    error
}

/// Converts an error of the application, with all its causes.
pub fn internal_error(error: anyhow::Error) -> Error {
    let mut converted = Error::internal_error();
    converted.message = plain_text(&format!("{error:#}"));
    converted
}

/// Converts an error at the start of a session. A missing login becomes the
/// error for which the client offers the sign-in.
pub fn session_error(error: anyhow::Error) -> Error {
    match error.downcast_ref::<DomainError>() {
        Some(
            cause @ (DomainError::NoDefaultSession | DomainError::ProviderNotAvailable { .. }),
        ) => {
            let mut converted = Error::auth_required();
            converted.message = plain_text(&format!(
                "{cause} Sign in from the editor or run `wissetty acp login` in a terminal."
            ));
            converted
        }
        _ => internal_error(error),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use agent_client_protocol::v1::schema::{
        EnvVariable, HttpHeader, ImageContent, McpServerHttp, McpServerSse, McpServerStdio,
    };
    use forge_domain::ToolCallArguments;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::*;

    fn link(name: &str, uri: &str) -> ContentBlock {
        ContentBlock::ResourceLink(ResourceLink::new(name, uri))
    }

    #[test]
    fn test_commands_are_sorted_and_can_be_typed() {
        let fixture = ["test", COMPACT, "two words", "check"]
            .map(|name| Command::default().name(name).description("Mine"))
            .to_vec();
        let actual = serde_json::to_value(available_commands(fixture)).unwrap();
        let custom = |name: &str| {
            json!({
                "name": name,
                "description": "Mine",
                "input": { "hint": "additional text (optional)" },
            })
        };
        let compact = json!({
            "name": "compact",
            "description": "Shorten the conversation to free up context",
        });
        let expected = json!({
            "availableCommands": [compact, custom("check"), custom("test")],
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_joins_text_and_links() {
        let fixture = [
            "Compare".into(),
            link("docs", "https://example.com/a"),
            "Then stop".into(),
            "Really".into(),
        ];
        let actual = prompt_text(&fixture).unwrap();
        let expected = "Compare docs (https://example.com/a)Then stop\nReally";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_link_never_attaches_a_file() {
        let fixture = [
            "See @".into(),
            link("[notes.txt]", "https://example.com/@[notes.txt]"),
        ];
        let actual = prompt_text(&fixture).unwrap();
        let expected = "See @ [notes.txt] (https://example.com/%40[notes.txt])";
        assert_eq!(actual, expected);
        assert_eq!(forge_domain::Attachment::parse_all(actual), vec![]);
    }

    #[test]
    fn test_prompt_refuses_other_content() {
        let fixture = [ContentBlock::Image(ImageContent::new("", "image/png"))];
        let actual = prompt_text(&fixture).unwrap_err().code;
        let expected = Error::invalid_params().code;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_prompt_refuses_an_empty_text() {
        let actual = prompt_text(&[" \n".into()]).is_err();
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_file_links() {
        let fixture = [
            "file:///work/my%20notes.md",
            "file:///app/%5Blocale%5D/page.tsx",
            "file:///work/a%23b.md",
            "file:///work/a:10",
            "file:///work/a%5D.md",
        ];
        let actual = fixture.map(|uri| prompt_text(&[link("file", uri)]).unwrap());
        let expected = [
            "@[/work/my notes.md]",
            "@[/app/[locale]/page.tsx]",
            "file (file:///work/a%23b.md)",
            "file (file:///work/a:10)",
            "file (file:///work/a%5D.md)",
        ];
        assert_eq!(actual, expected);
    }

    #[cfg(windows)]
    #[test]
    fn test_file_link_with_a_drive() {
        let actual = prompt_text(&[link("file", "file:///C:/my%20work/a.md")]).unwrap();
        let expected = "@[C:\\my work\\a.md]";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_servers() {
        let fixture = vec![
            McpServer::Stdio(
                McpServerStdio::new("local", "/bin/server")
                    .args(vec!["--fast".to_string()])
                    .env(vec![EnvVariable::new("KEY", "value")]),
            ),
            McpServer::Http(
                McpServerHttp::new("remote", "https://example.com/mcp")
                    .headers(vec![HttpHeader::new("Authorization", "Bearer abc")]),
            ),
        ];
        let actual = mcp_config(fixture).unwrap();

        let env = BTreeMap::from([("KEY".to_string(), "value".to_string())]);
        let mut remote = McpServerConfig::new_http("https://example.com/mcp");
        if let McpServerConfig::Http(http) = &mut remote {
            http.headers = [("Authorization".to_string(), "Bearer abc".to_string())].into();
        }
        let expected = McpConfig::from(BTreeMap::from([
            (
                ServerName::from("local".to_string()),
                McpServerConfig::new_stdio("/bin/server", vec!["--fast".to_string()], Some(env)),
            ),
            (ServerName::from("remote".to_string()), remote),
        ]));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_server_with_sse_is_refused() {
        let fixture = vec![McpServer::Sse(McpServerSse::new(
            "old",
            "https://example.com",
        ))];
        let actual = mcp_config(fixture).is_err();
        let expected = true;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_tool_call_accepts_another_spelling() {
        let arguments = json!({"command": "ls"});
        let fixture =
            ToolCallFull::new("Shell").arguments(ToolCallArguments::from(arguments.clone()));
        let actual = tool_call("1", &fixture);
        let expected = ToolCall::new("1", "Shell")
            .kind(ToolKind::Execute)
            .status(ToolCallStatus::InProgress)
            .raw_input(arguments);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_title_is_one_plain_line() {
        let fixture = TitleFormat::debug("Execute").sub_title("\u{1b}[1mls\u{1b}[0m\npwd");
        let actual = title_text(&fixture);
        let expected = "Execute ls pwd";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_code_block_cannot_be_left() {
        let actual = code_block("a\n````\n\tb\n");
        let expected = ToolCallContent::from("`````\na\n````\n\tb\n`````");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_operation_shows_hidden_characters() {
        let fixture = PermissionOperation::Execute {
            command: "echo \u{1b}[2K\u{202e}\nrm a".to_string(),
            cwd: PathBuf::from("/work"),
        };
        let actual = operation_content(&fixture);
        let expected = vec![
            ToolCallContent::from("```\necho \\u{1b}[2K\\u{202e}\nrm a\n```"),
            ToolCallContent::from("```\nDirectory: /work\n```"),
        ];
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_different_paths_look_different() {
        let fixture = ["/a\nb", r"/a\nb", "/a\n"];
        let actual = fixture.map(|path| path_text(Path::new(path)));
        let expected = [r"/a\nb", r"/a\\nb", r"/a\n"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_title_stays_on_one_line() {
        let actual = question_title("Run a\n\u{1b}[2Kb?");
        let expected = "Run a\\n\\u{1b}[2Kb?";
        assert_eq!(actual, expected);
    }

    fn question_fixture() -> PermissionQuestion {
        let operation =
            PermissionOperation::Execute { command: "ls".to_string(), cwd: PathBuf::from("/work") };
        PermissionQuestion::new("Run ls?", operation)
    }

    #[test]
    fn test_permission_options_without_remembering() {
        let fixture = question_fixture().can_remember(false);
        let actual: Vec<_> = permission_options(&fixture)
            .into_iter()
            .map(|option| option.kind)
            .collect();
        let expected = vec![
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::RejectOnce,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_permission_answers() {
        let mut fixture: Vec<_> = permission_options(&question_fixture())
            .into_iter()
            .map(|option| Some(option.option_id))
            .collect();
        fixture.extend([Some("else".into()), None]);
        let actual: Vec<_> = fixture
            .iter()
            .map(|id| permission_answer(id.as_ref()))
            .collect();
        let expected = vec![
            PolicyPermission::Accept,
            PolicyPermission::AcceptAndRemember,
            PolicyPermission::Reject,
            PolicyPermission::Reject,
            PolicyPermission::Reject,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_form() {
        let rows = || vec!["Same".to_string(), "Same".to_string()];
        let fixture = [
            QuestionKind::Text,
            QuestionKind::One(rows()),
            QuestionKind::Many(rows()),
        ];
        let actual = fixture.map(|kind| serde_json::to_value(question_form(&kind)).unwrap());

        let options = json!([
            { "const": "0", "title": "Same" },
            { "const": "1", "title": "Same" },
        ]);
        let expected = [
            json!({ "type": "string", "title": "Answer" }),
            json!({ "type": "string", "title": "Answer", "oneOf": options }),
            json!({ "type": "array", "title": "Answer", "items": { "anyOf": options } }),
        ]
        .map(|field| {
            json!({
                "type": "object",
                "properties": { "answer": field },
                "required": ["answer"],
            })
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_answers() {
        let text = || QuestionKind::Text;
        let one = || QuestionKind::One(vec!["a".to_string(), "b".to_string()]);
        let many = || QuestionKind::Many(vec!["a".to_string(), "b".to_string()]);
        let accept = |answer: Value| json!({ "action": "accept", "content": { "answer": answer } });
        let fixture = [
            (text(), accept(json!("1"))),
            (one(), accept(json!("1"))),
            (many(), accept(json!(["0", "1"]))),
            (one(), accept(json!("b"))),
            (many(), accept(json!("1"))),
            (text(), accept(json!(1))),
            (text(), json!({ "action": "accept" })),
            (text(), json!({ "action": "decline" })),
            (text(), json!({ "action": "cancel" })),
            (text(), json!({ "action": "later" })),
        ];
        let actual = fixture
            .map(|(kind, action)| question_answer(&kind, serde_json::from_value(action).unwrap()));
        let expected = [
            Some(ClientAnswer::Text("1".to_string())),
            Some(ClientAnswer::Rows(vec![1])),
            Some(ClientAnswer::Rows(vec![0, 1])),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_internal_error_has_all_causes() {
        let fixture = anyhow::anyhow!("no key").context("The request failed");
        let actual = internal_error(fixture).message;
        let expected = "The request failed: no key";
        assert_eq!(actual, expected);
    }
}
