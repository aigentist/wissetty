use std::sync::Arc;
use std::time::Duration;

use derive_setters::Setters;
use forge_config::RetryConfig;
use forge_domain::{
    Agent, ChatCompletionMessageFull, Context, ContextMessage, FinishReason, Model,
    ResultStreamExt, ToolCallFull, Usage,
};

use crate::TemplateEngine;
use crate::agent::AgentService;
use crate::request::prepare_request;
use crate::retry::retry_with_config;

/// What a model contributed to the summary of a compaction.
#[derive(Debug, Default, Clone, PartialEq, Setters)]
#[setters(strip_option, into)]
pub(crate) struct ModelNotes {
    /// Notes for the summary. They replace those of an earlier summary.
    pub text: Option<String>,
    /// Usage of the request, also if its answer was refused
    pub usage: Option<Usage>,
    /// Why there is no text
    pub failure: Option<String>,
}

/// Asks the model of an agent for its part of a compaction summary.
pub(crate) struct SummaryWriter<S>(Arc<S>);

impl<S> SummaryWriter<S> {
    /// Creates a writer that sends its request with `services`.
    pub(crate) fn new(services: Arc<S>) -> Self {
        Self(services)
    }
}

impl<S: AgentService> SummaryWriter<S> {
    /// Asks for notes about the conversation. The request repeats the stored
    /// context, so that the prompt cache of the provider can be used. A failed
    /// request and an unusable answer are reported in the result, because the
    /// compaction goes on without the notes.
    ///
    /// # Arguments
    /// * `agent` - The agent whose model answers
    /// * `models` - The models of its provider
    /// * `context` - The stored context before the compaction
    /// * `retry` - How a failed request is repeated
    pub(crate) async fn write(
        &self,
        agent: &Agent,
        models: &[Model],
        context: Context,
        retry: &RetryConfig,
    ) -> ModelNotes {
        let answer = match self.ask(agent, models, context, retry).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!(?error, "The request for the summary failed");
                return ModelNotes::default().failure(format!("the request failed: {error:#}"));
            }
        };

        let usage = Some(answer.usage).filter(|usage| *usage != Usage::default());
        // The other half stays for the facts
        let limit = agent.compact.summary_limit() / 2;
        let notes = match check(&answer, limit) {
            Ok(text) => ModelNotes::default().text(text),
            Err(reason) => ModelNotes::default().failure(reason),
        };
        ModelNotes { usage, ..notes }
    }

    async fn ask(
        &self,
        agent: &Agent,
        models: &[Model],
        context: Context,
        retry: &RetryConfig,
    ) -> anyhow::Result<ChatCompletionMessageFull> {
        let instruction = TemplateEngine::default()
            .render("wissetty-model-summary-request.md", &serde_json::json!({}))?;
        let context =
            context.add_message(ContextMessage::user(instruction, Some(agent.model.clone())));
        let request = prepare_request(agent, models, context);

        retry_with_config(
            retry,
            || async {
                self.0
                    .chat_agent(&agent.model, request.clone(), Some(agent.provider.clone()))
                    .await?
                    .into_full(false)
                    .await
            },
            None::<fn(&anyhow::Error, Duration)>,
        )
        .await
    }
}

/// Returns the text of a usable answer, otherwise the reason against it.
fn check(answer: &ChatCompletionMessageFull, limit: usize) -> Result<&str, &'static str> {
    let text = answer.content.trim();
    let has_xml_call = ToolCallFull::try_from_xml(text).map_or(true, |calls| !calls.is_empty());
    if !answer.tool_calls.is_empty() || has_xml_call {
        return Err("the model called a tool instead of writing the summary");
    }
    match answer.finish_reason {
        Some(FinishReason::Stop) => {}
        Some(FinishReason::Length) => return Err("the answer of the model was cut off"),
        Some(FinishReason::ContentFilter) => return Err("the provider blocked the answer"),
        _ => return Err("the answer of the model is incomplete"),
    }
    if text.is_empty() {
        return Err("the answer of the model is empty");
    }
    if ContextMessage::user(text, None).token_count_approx() > limit {
        return Err("the answer of the model is too long");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use forge_domain::{
        AgentId, ChatCompletionMessage, Content, ModelId, ProviderId, TokenCount, ToolCall,
        ToolName,
    };
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::test_services::{Parts, Reply, TestServices};

    /// Part of the instruction
    const INSTRUCTION: &str = "about to be shortened";

    fn usage() -> Usage {
        Usage {
            prompt_tokens: TokenCount::Actual(100),
            completion_tokens: TokenCount::Actual(10),
            total_tokens: TokenCount::Actual(110),
            ..Default::default()
        }
    }

    fn answer(text: &str) -> ChatCompletionMessage {
        ChatCompletionMessage::assistant(Content::full(text)).usage(usage())
    }

    async fn write(reply: Reply) -> ModelNotes {
        let agent = Agent::new(
            AgentId::WISSETTY,
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        );
        let services = TestServices::new(Parts::default().replies(INSTRUCTION, [reply]));
        let context = Context::default().add_message(ContextMessage::user("Do it", None));
        let retry = RetryConfig::default().max_attempts(0usize);
        SummaryWriter::new(Arc::new(services))
            .write(&agent, &[], context, &retry)
            .await
    }

    /// Checks that an answer gives only the reason and its usage.
    async fn check_refused(answer: ChatCompletionMessage, reason: &str) {
        let actual = write(Ok(vec![answer])).await;
        let expected = ModelNotes::default().usage(usage()).failure(reason);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_complete_answer_is_used() {
        let fixture = answer(" Chose SQLite\n").finish_reason(FinishReason::Stop);
        let actual = write(Ok(vec![fixture])).await;
        let expected = ModelNotes::default().text("Chose SQLite").usage(usage());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_failed_request_is_reported() {
        let actual = write(Err("No network")).await;
        let expected = ModelNotes::default().failure("the request failed: No network");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_tool_call_is_refused() {
        let call = ToolCall::Full(ToolCallFull::new(ToolName::new("read")));
        let fixture = answer("Text")
            .add_tool_call(call)
            .finish_reason(FinishReason::ToolCalls);
        check_refused(
            fixture,
            "the model called a tool instead of writing the summary",
        )
        .await;
    }

    #[tokio::test]
    async fn test_xml_tool_call_is_refused() {
        let text = r#"<wissetty_tool_call>{"name":"read","arguments":{}}</wissetty_tool_call>"#;
        check_refused(
            answer(text).finish_reason(FinishReason::Stop),
            "the model called a tool instead of writing the summary",
        )
        .await;
    }

    #[tokio::test]
    async fn test_cut_off_answer_is_refused() {
        check_refused(
            answer("Chose").finish_reason(FinishReason::Length),
            "the answer of the model was cut off",
        )
        .await;
    }

    #[tokio::test]
    async fn test_answer_without_a_finish_reason_is_refused() {
        check_refused(answer("Chose"), "the answer of the model is incomplete").await;
    }

    #[tokio::test]
    async fn test_long_answer_is_refused() {
        check_refused(
            answer(&"word ".repeat(20_000)).finish_reason(FinishReason::Stop),
            "the answer of the model is too long",
        )
        .await;
    }

    #[test]
    fn test_blocked_and_empty_answers_are_refused() {
        let fixture = |text: &str, reason| ChatCompletionMessageFull {
            content: text.to_string(),
            thought_signature: None,
            reasoning: None,
            tool_calls: vec![],
            reasoning_details: None,
            usage: Usage::default(),
            finish_reason: Some(reason),
            phase: None,
        };
        let blocked = fixture("Chose", FinishReason::ContentFilter);
        let empty = fixture(" \n", FinishReason::Stop);

        let actual = [check(&blocked, 100), check(&empty, 100)];

        let expected = [
            Err("the provider blocked the answer"),
            Err("the answer of the model is empty"),
        ];
        assert_eq!(actual, expected);
    }
}
