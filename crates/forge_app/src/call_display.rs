//! Events that only the experimental layout `tool_layout` shows: calls that
//! failed and calls that a hook blocked. They are for the user only, the
//! result for the model never depends on them.

use forge_config::ForgeConfig;
use forge_domain::{
    CallHeader, CallKind, Category, ChatResponse, ChatResponseContent, Environment, TitleFormat,
    ToolCallContext, ToolCallFull, ToolCatalog,
};

use crate::EnvironmentInfra;
use crate::fmt::content::FormatContent;
use crate::tool_registry::mcp_title;
use crate::utils::single_line;

/// A closed channel must not change the result of a tool that has already run,
/// so an error is only logged.
pub(crate) async fn show(
    context: &ToolCallContext,
    messages: impl IntoIterator<Item = ChatResponse>,
) {
    for message in messages {
        if let Err(err) = context.send(message).await {
            tracing::warn!(error = %err, "Failed to show a message about a tool call");
        }
    }
}

/// The agent view shows the calls of its subagents itself.
pub(crate) fn has_layout<S: EnvironmentInfra<Config = ForgeConfig>>(
    services: &S,
    context: &ToolCallContext,
) -> bool {
    context.detached_thread().is_none()
        && services.get_config().is_ok_and(|config| config.tool_layout)
}

fn describe_error(error: &anyhow::Error) -> String {
    let mut description = String::new();
    for cause in error.chain() {
        let cause = cause.to_string();
        let line = cause.lines().next().unwrap_or_default().trim();
        // Some errors already contain the text of their source
        if line.is_empty() || description.contains(line) {
            continue;
        }
        if !description.is_empty() {
            description.truncate(description.trim_end_matches(['.', ':']).len());
            description.push_str(": ");
        }
        description.push_str(line);
    }
    description
}

pub(crate) fn failure_title(kind: CallKind, name: &str, reason: &str) -> TitleFormat {
    let reason = reason.lines().find(|line| !line.trim().is_empty());
    TitleFormat::error(name)
        .sub_title(single_line(reason.unwrap_or("failed")))
        .kind(kind)
}

pub(crate) async fn show_failure(context: &ToolCallContext, call: &ToolCallFull, reason: &str) {
    let kind = match ToolCatalog::contains(&call.name) {
        true => CallKind::Run,
        false => CallKind::Mcp,
    };
    show(
        context,
        [failure_title(kind, call.name.as_str(), reason).into()],
    )
    .await;
}

pub(crate) async fn show_error(
    context: &ToolCallContext,
    call: &ToolCallFull,
    error: &anyhow::Error,
) {
    show_failure(context, call, &describe_error(error)).await;
}

pub(crate) async fn show_failed_agent(
    context: &ToolCallContext,
    name: &str,
    error: &anyhow::Error,
) {
    let title = failure_title(CallKind::Agent, name, &describe_error(error));
    show(context, [title.into()]).await;
}

pub(crate) fn blocked_messages(
    call: &ToolCallFull,
    environment: &Environment,
    has_arguments: bool,
    reason: &str,
) -> [ChatResponse; 2] {
    let content = ToolCatalog::try_from(call.clone())
        .ok()
        .and_then(|tool| tool.to_content(environment));
    let title = match content {
        Some(ChatResponseContent::ToolInput(title)) => title,
        _ if ToolCatalog::contains(&call.name) => {
            let header = CallHeader::new(CallKind::Run, call.name.as_str());
            TitleFormat::error(call.name.as_str()).header(header)
        }
        _ => mcp_title(call, has_arguments),
    };
    let reason = ChatResponseContent::ToolOutput(reason.to_string());
    [
        title.category(Category::Blocked).into(),
        ChatResponse::TaskMessage { content: reason },
    ]
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_describe_error_names_each_cause_once() {
        let fixture = [
            anyhow!("no such file").context("Failed to read a.rs.\nTry another"),
            anyhow!("no such file").context("Failed: no such file"),
            anyhow!("timeout"),
        ];

        let actual = fixture.map(|error| describe_error(&error));

        let expected = [
            "Failed to read a.rs: no such file",
            "Failed: no such file",
            "timeout",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failure_title_has_the_first_line_with_text() {
        let fixture = ["\n  not found \nmore", "\n"];

        let actual = fixture.map(|reason| {
            let title = failure_title(CallKind::Mcp, "search", reason);
            (title.category, title.header)
        });

        let header = CallHeader::new(CallKind::Mcp, "search");
        let expected = [
            (
                Category::Error,
                Some(header.clone().parameters("not found")),
            ),
            (Category::Error, Some(header.parameters("failed"))),
        ];
        assert_eq!(actual, expected);
    }
}
