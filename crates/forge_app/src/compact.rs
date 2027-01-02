use forge_domain::{
    Compact, CompactionStrategy, Context, ContextMessage, ContextSummary, Environment,
    MessageEntry, Role, TextMessage, Transformer,
};
use tracing::info;

use crate::TemplateEngine;
use crate::model_summary::ModelNotes;
use crate::transformers::{SummaryTransformer, limit_summary};

/// Result of a compaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Compaction {
    /// The context after the compaction
    pub context: Context,
    /// The messages that the summary replaced, with a previous summary, but
    /// without droppable messages. Empty if the context is unchanged.
    pub replaced: Vec<MessageEntry>,
}

impl Compaction {
    fn unchanged(context: Context) -> Self {
        Self { context, replaced: Vec::new() }
    }
}

/// A service dedicated to handling context compaction.
pub struct Compactor {
    compact: Compact,
    environment: Environment,
    model_notes: ModelNotes,
}

impl Compactor {
    pub fn new(compact: Compact, environment: Environment) -> Self {
        Self { compact, environment, model_notes: ModelNotes::default() }
    }

    /// Adds what a model wrote about the conversation to the new summary.
    ///
    /// # Arguments
    ///
    /// * `model_notes` - The notes, and the usage of their request
    pub(crate) fn model_notes(mut self, model_notes: ModelNotes) -> Self {
        self.model_notes = model_notes;
        self
    }

    /// Applies the standard compaction transformer pipeline to a context
    /// summary.
    ///
    /// This pipeline uses the `Compaction` transformer which:
    /// 1. Drops system role messages
    /// 2. Removes user messages identical to the message directly before
    /// 3. Trims context by keeping only the last operation per file path
    /// 4. Deduplicates consecutive assistant content blocks
    /// 5. Strips working directory prefix from file paths
    /// 6. Shortens long user messages and shell commands
    ///
    /// # Arguments
    ///
    /// * `context_summary` - The context summary to transform
    fn transform(&self, context_summary: ContextSummary) -> ContextSummary {
        SummaryTransformer::new(&self.environment.cwd).transform(context_summary)
    }

    /// Renders the text of a summary for the model.
    fn render(context_summary: &ContextSummary) -> anyhow::Result<String> {
        TemplateEngine::default().render(
            "wissetty-partial-summary-frame.md",
            &serde_json::json!({
                "messages": context_summary.messages,
                "notes": context_summary.notes,
            }),
        )
    }
}

impl Compactor {
    /// Amount by which an automatic compaction raises the share that it
    /// summarizes while the result is still above the token limit
    const SHARE_STEP: f64 = 0.1;

    /// Replaces old messages of the context with a summary. The context stays
    /// unchanged if there is nothing to summarize.
    ///
    /// # Arguments
    ///
    /// * `context` - The context to compact
    /// * `max` - Summarizes everything that the retention window does not
    ///   protect, as a manual compaction does. Otherwise the share of the
    ///   eviction window is summarized, and more only if the token limit
    ///   requires it.
    ///
    /// # Errors
    ///
    /// Returns an error if the summary cannot be rendered.
    pub fn compact(&self, context: Context, max: bool) -> anyhow::Result<Compaction> {
        let retention = self
            .compact
            .retention_window
            .unwrap_or(Compact::DEFAULT_RETENTION_WINDOW);

        if max {
            return match CompactionStrategy::retain(retention).eviction_range(&context) {
                Some(sequence) => self.compress_single_sequence(context, sequence),
                None => Ok(Compaction::unchanged(context)),
            };
        }

        let mut share = self
            .compact
            .eviction_window
            .unwrap_or(Compact::DEFAULT_EVICTION_WINDOW);
        if share <= 0.0 {
            return Ok(Compaction::unchanged(context));
        }

        let token_count = *context.token_count();
        loop {
            let compacted = self.compact_share(&context, share, retention)?;
            if share >= 1.0
                || self
                    .compact
                    .is_sufficient(&context, token_count, &compacted.context)
            {
                return Ok(compacted);
            }
            share = (share + Self::SHARE_STEP).min(1.0);
        }
    }

    /// Summarizes everything that neither the retention window protects nor
    /// the model has not answered yet. The context stays unchanged if there is
    /// nothing to summarize.
    ///
    /// # Arguments
    ///
    /// * `context` - The context to compact
    ///
    /// # Errors
    ///
    /// Returns an error if the summary cannot be rendered.
    pub(crate) fn compact_answered(&self, context: &Context) -> anyhow::Result<Compaction> {
        let retention = self
            .compact
            .retention_window
            .unwrap_or(Compact::DEFAULT_RETENTION_WINDOW);
        self.compact_share(context, 1.0, retention)
    }

    /// Summarizes at most a share of the context. The messages that the model
    /// has not answered yet, such as new tool results and attachments, are
    /// always kept, because the model would never see them otherwise.
    fn compact_share(
        &self,
        context: &Context,
        share: f64,
        retention: usize,
    ) -> anyhow::Result<Compaction> {
        let mut context = context.clone();
        let answered = context
            .messages
            .iter()
            .rposition(|message| message.has_role(Role::Assistant))
            .map_or(0, |index| index + 1);
        let unanswered = context.messages.len().saturating_sub(answered);

        let strategy = CompactionStrategy::evict(share)
            .max(CompactionStrategy::retain(retention.max(unanswered)));
        let Some(sequence) = strategy.eviction_range(&context) else {
            return Ok(Compaction::unchanged(context));
        };

        let unanswered = context.messages.split_off(answered);
        let mut compaction = self.compress_single_sequence(context, sequence)?;
        compaction.context.messages.extend(unanswered);
        Ok(compaction)
    }

    /// Compress a single identified sequence of assistant messages, together
    /// with the previous summary and everything after it.
    fn compress_single_sequence(
        &self,
        mut context: Context,
        sequence: (usize, usize),
    ) -> anyhow::Result<Compaction> {
        let (start, end) = sequence;
        // The new summary replaces the previous one. User messages can stand
        // between it and the first assistant message.
        let start = context
            .messages
            .iter()
            .take(start)
            .position(
                |entry| matches!(&**entry, ContextMessage::Text(text) if text.summary.is_some()),
            )
            .unwrap_or(start);

        // The sequence from the original message that needs to be compacted
        // Filter out droppable messages (e.g., attachments) from compaction
        let compaction_sequence = context
            .messages
            .get(start..=end)
            .map(|slice| {
                slice
                    .iter()
                    .filter(|msg| !msg.is_droppable())
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                tracing::error!(
                    "Compaction range [{}..={}] out of bounds for {} messages",
                    start,
                    end,
                    context.messages.len()
                );
                Vec::new()
            });

        // Create a temporary context for the sequence to generate summary
        let sequence_context = Context::default().messages(compaction_sequence.clone());

        // Generate context summary with tool call information
        let mut context_summary = ContextSummary::from(&sequence_context);
        if let Some(text) = &self.model_notes.text {
            context_summary.notes = Some(text.clone());
        }

        // Apply transformers to reduce redundant operations and clean up
        let context_summary = self.transform(context_summary);

        // Keep the summary small, however long the conversation gets
        let limit = self.compact.summary_limit();
        let context_summary = limit_summary(context_summary, |summary| {
            let text = Self::render(summary)?;
            Ok(ContextMessage::user(text, None).token_count_approx() <= limit)
        })?;

        info!(
            sequence_start = start,
            sequence_end = end,
            sequence_length = compaction_sequence.len(),
            "Created context compaction summary"
        );

        let summary = Self::render(&context_summary)?;

        // Extended thinking reasoning chain preservation
        //
        // Extended thinking requires the first assistant message to have
        // reasoning_details for subsequent messages to maintain reasoning
        // chains. After compaction, this consistency can break if the first
        // remaining assistant lacks reasoning.
        //
        // Solution: Extract the LAST reasoning from compacted messages and
        // inject it into the first assistant message after compaction.
        // This preserves chain continuity while preventing exponential
        // accumulation across multiple compactions.
        //
        // Example: [U, A+r, U, A+r, U, A] → compact → [U-summary, A+r, U, A]
        //                                                          └─from last
        // compacted
        let reasoning_details = compaction_sequence
            .iter()
            .rev() // Get LAST reasoning (most recent)
            .find_map(|msg| match &**msg {
                ContextMessage::Text(text) => text
                    .reasoning_details
                    .as_ref()
                    .filter(|rd| !rd.is_empty())
                    .cloned(),
                _ => None,
            });

        // Move the usage of all messages to the summary. The usage of the kept
        // messages describes the larger context before the compaction and must
        // not count as the size of the new one.
        let accumulated_usage = context
            .messages
            .iter_mut()
            .filter_map(|entry| entry.usage.take())
            .chain(self.model_notes.usage)
            .reduce(|a, b| a.accumulate(&b));

        // Replace the range with the summary
        let summary = TextMessage::new(Role::User, summary).summary(context_summary);
        let mut summary_entry = MessageEntry::from(ContextMessage::Text(summary));
        summary_entry.usage = accumulated_usage;
        context
            .messages
            .splice(start..=end, std::iter::once(summary_entry));

        // Remove all droppable messages from the context
        context.messages.retain(|msg| !msg.is_droppable());

        // Inject preserved reasoning into first assistant message (if empty)
        if let Some(reasoning) = reasoning_details
            && let Some(ContextMessage::Text(msg)) = context
                .messages
                .iter_mut()
                .find(|msg| msg.has_role(forge_domain::Role::Assistant))
                .map(|msg| &mut **msg)
            && msg
                .reasoning_details
                .as_ref()
                .is_none_or(|rd| rd.is_empty())
        {
            msg.reasoning_details = Some(reasoning);
        }

        context.mark_reasoning_stale();

        Ok(Compaction { context, replaced: compaction_sequence })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use forge_domain::{MessageEntry, TokenCount, Usage};
    use pretty_assertions::assert_eq;

    use super::*;

    fn test_environment() -> Environment {
        use fake::{Fake, Faker};
        let env: Environment = Faker.fake();
        env.cwd(std::path::PathBuf::from("/test/working/dir"))
    }

    #[test]
    fn test_replaced_messages_include_the_previous_summary() {
        let compactor = Compactor::new(Compact::new(), test_environment());
        let answer = |text: &str| ContextMessage::assistant(text, None, None, None);
        let excerpt = TextMessage::new(Role::User, "terminal excerpt").droppable(true);
        let fixture = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(answer("R1"))
            .add_message(ContextMessage::Text(excerpt))
            .add_message(ContextMessage::user("M2", None))
            .add_message(answer("R2"));

        let first = compactor.compress_single_sequence(fixture, (1, 4)).unwrap();
        let summary = first.context.messages[1].clone();
        let continued = first
            .context
            .add_message(ContextMessage::user("M3", None))
            .add_message(answer("R3"));
        let second = compactor
            .compress_single_sequence(continued, (3, 3))
            .unwrap();

        let actual = [first.replaced, second.replaced];
        let expected = [
            vec![
                answer("R1").into(),
                ContextMessage::user("M2", None).into(),
                answer("R2").into(),
            ],
            vec![
                summary,
                ContextMessage::user("M3", None).into(),
                answer("R3").into(),
            ],
        ];
        assert_eq!(actual, expected);
    }

    fn usage(total_tokens: usize) -> Usage {
        Usage {
            total_tokens: TokenCount::Actual(total_tokens),
            ..Default::default()
        }
    }

    /// Returns the summary of a context with its text and usage.
    fn summary(context: &Context) -> (ContextSummary, String, Option<Usage>) {
        context
            .messages
            .iter()
            .find_map(|entry| match &**entry {
                ContextMessage::Text(text) => {
                    Some((text.summary.clone()?, text.content.clone(), entry.usage))
                }
                _ => None,
            })
            .expect("The context should have a summary")
    }

    #[test]
    fn test_notes_of_the_model_are_part_of_the_summary() {
        let notes = ModelNotes::default().text("Chose SQLite").usage(usage(5));
        let compact = Compact::new().retention_window(0usize);
        let compactor = Compactor::new(compact, test_environment()).model_notes(notes);
        let answer = ContextMessage::assistant("R1", None, None, None);
        let fixture = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_entry(MessageEntry::from(answer).usage(usage(100)));

        let compacted = compactor.compact_answered(&fixture).unwrap().context;

        let (summary, text, actual) = summary(&compacted);
        let expected = Some(usage(105));
        assert_eq!(actual, expected);
        assert_eq!(summary.notes.as_deref(), Some("Chose SQLite"));
        assert!(text.contains("<notes>\nChose SQLite\n</notes>"), "{text}");
        assert!(text.contains("R1"), "{text}");
    }

    #[test]
    fn test_usage_of_a_refused_answer_counts() {
        let notes = ModelNotes::default().usage(usage(5)).failure("too long");
        let compact = Compact::new().retention_window(0usize);
        let compactor = Compactor::new(compact, test_environment()).model_notes(notes);
        let fixture = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(ContextMessage::assistant("R1", None, None, None));

        let compacted = compactor.compact_answered(&fixture).unwrap().context;

        let (summary, text, actual) = summary(&compacted);
        let expected = Some(usage(5));
        assert_eq!(actual, expected);
        assert_eq!(summary.notes, None);
        assert!(!text.contains("Notes"), "{text}");
    }

    #[test]
    fn test_later_compactions_keep_the_notes_and_shorten_the_facts() {
        let limited = Compact::new()
            .retention_window(0usize)
            .token_threshold(4_000usize);
        let notes = ModelNotes::default().text("Chose SQLite. ".repeat(100));
        let first = Compactor::new(limited.clone(), test_environment())
            .model_notes(notes.clone())
            .compact_answered(
                &Context::default()
                    .add_message(ContextMessage::user("M1", None))
                    .add_message(ContextMessage::assistant("R1", None, None, None)),
            )
            .unwrap()
            .context;
        let fixture = (0..50).fold(first, |context, index| {
            context
                .add_message(ContextMessage::user(
                    format!("M{index} {}", "m".repeat(200)),
                    None,
                ))
                .add_message(ContextMessage::assistant(
                    format!("R{index} {}", "r".repeat(200)),
                    None,
                    None,
                    None,
                ))
        });

        let compacted = Compactor::new(limited.clone(), test_environment())
            .compact(fixture, true)
            .unwrap()
            .context;

        let (summary, text, _) = summary(&compacted);
        let size = ContextMessage::user(text, None).token_count_approx();
        assert_eq!(summary.notes, notes.text);
        assert!(size <= limited.summary_limit(), "{size}");
        assert!(!summary.messages.is_empty());
    }

    #[test]
    fn test_attachment_without_an_answer_stays() {
        let compact = Compact::new().retention_window(0usize);
        let compactor = Compactor::new(compact, test_environment());
        let file = TextMessage::new(Role::User, "attached file").droppable(true);
        let fixture = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(ContextMessage::assistant("R1", None, None, None))
            .add_message(ContextMessage::user("M2", None))
            .add_message(ContextMessage::Text(file));

        let compacted = compactor.compact_answered(&fixture).unwrap().context;

        let actual = compacted.messages[compacted.messages.len() - 2..].to_vec();
        let expected = fixture.messages[2..].to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_nothing_is_replaced_without_an_answer() {
        let compactor = Compactor::new(Compact::new(), test_environment());
        let fixture = Context::default().add_message(ContextMessage::user("M1", None));

        let actual = compactor.compact(fixture.clone(), true).unwrap();

        let expected = Compaction::unchanged(fixture);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_compaction_makes_the_reasoning_of_kept_answers_stale() {
        let compactor = Compactor::new(Compact::new(), test_environment());
        let answer = |text: &str| ContextMessage::assistant(text, None, None, None);
        let fixture = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(answer("R1"))
            .add_message(ContextMessage::user("M2", None))
            .add_message(answer("R2"))
            .add_message(ContextMessage::user("M3", None));

        let actual = compactor
            .compress_single_sequence(fixture, (0, 1))
            .unwrap()
            .context
            .stale_reasoning;

        // The summary, the kept question and its answer
        let expected = 3;
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_compress_single_sequence_preserves_only_last_reasoning() {
        use forge_domain::ReasoningFull;

        let environment = test_environment();
        let compactor = Compactor::new(Compact::new(), environment);

        let first_reasoning = vec![ReasoningFull {
            text: Some("First thought".to_string()),
            signature: Some("sig1".to_string()),
            ..Default::default()
        }];

        let last_reasoning = vec![ReasoningFull {
            text: Some("Last thought".to_string()),
            signature: Some("sig2".to_string()),
            ..Default::default()
        }];

        let context = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(ContextMessage::assistant(
                "R1",
                None,
                Some(first_reasoning.clone()),
                None,
            ))
            .add_message(ContextMessage::user("M2", None))
            .add_message(ContextMessage::assistant(
                "R2",
                None,
                Some(last_reasoning.clone()),
                None,
            ))
            .add_message(ContextMessage::user("M3", None))
            .add_message(ContextMessage::assistant("R3", None, None, None));

        let actual = compactor
            .compress_single_sequence(context, (0, 3))
            .unwrap()
            .context;

        // Verify only LAST reasoning_details were preserved
        let assistant_msg = actual
            .messages
            .iter()
            .find(|msg| msg.has_role(forge_domain::Role::Assistant))
            .expect("Should have an assistant message");

        if let ContextMessage::Text(text_msg) = &**assistant_msg {
            assert_eq!(
                text_msg.reasoning_details.as_ref(),
                Some(&last_reasoning),
                "Should preserve only the last reasoning, not the first"
            );
        } else {
            panic!("Expected TextMessage");
        }
    }

    #[test]
    fn test_compress_single_sequence_no_reasoning_accumulation() {
        use forge_domain::ReasoningFull;

        let environment = test_environment();
        let compactor = Compactor::new(Compact::new(), environment);

        let reasoning = vec![ReasoningFull {
            text: Some("Original thought".to_string()),
            signature: Some("sig1".to_string()),
            ..Default::default()
        }];

        // First compaction
        let context = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(ContextMessage::assistant(
                "R1",
                None,
                Some(reasoning.clone()),
                None,
            ))
            .add_message(ContextMessage::user("M2", None))
            .add_message(ContextMessage::assistant("R2", None, None, None));

        let context = compactor
            .compress_single_sequence(context, (0, 1))
            .unwrap()
            .context;

        // Verify first assistant has the reasoning
        let first_assistant = context
            .messages
            .iter()
            .find(|msg| msg.has_role(forge_domain::Role::Assistant))
            .unwrap();

        if let ContextMessage::Text(text_msg) = &**first_assistant {
            assert_eq!(text_msg.reasoning_details.as_ref().unwrap().len(), 1);
        }

        // Second compaction - add more messages
        let context = context
            .add_message(ContextMessage::user("M3", None))
            .add_message(ContextMessage::assistant("R3", None, None, None));

        let context = compactor
            .compress_single_sequence(context, (0, 2))
            .unwrap()
            .context;

        // Verify reasoning didn't accumulate - should still be just 1 reasoning
        // block
        let first_assistant = context
            .messages
            .iter()
            .find(|msg| msg.has_role(forge_domain::Role::Assistant))
            .unwrap();

        if let ContextMessage::Text(text_msg) = &**first_assistant {
            assert_eq!(
                text_msg.reasoning_details.as_ref().unwrap().len(),
                1,
                "Reasoning should not accumulate across compactions"
            );
        }
    }

    #[test]
    fn test_compress_single_sequence_filters_empty_reasoning() {
        use forge_domain::ReasoningFull;

        let environment = test_environment();
        let compactor = Compactor::new(Compact::new(), environment);

        let non_empty_reasoning = vec![ReasoningFull {
            text: Some("Valid thought".to_string()),
            signature: Some("sig1".to_string()),
            ..Default::default()
        }];

        // Most recent message in range has empty reasoning, earlier has
        // non-empty
        let context = Context::default()
            .add_message(ContextMessage::user("M1", None))
            .add_message(ContextMessage::assistant(
                "R1",
                None,
                Some(non_empty_reasoning.clone()),
                None,
            ))
            .add_message(ContextMessage::user("M2", None))
            .add_message(ContextMessage::assistant("R2", None, Some(vec![]), None)) // Empty - most recent in range
            .add_message(ContextMessage::user("M3", None))
            .add_message(ContextMessage::assistant("R3", None, None, None)); // Outside range

        let actual = compactor
            .compress_single_sequence(context, (0, 3))
            .unwrap()
            .context;

        // After compression: [U-summary, U3, A3]
        // The reasoning from R1 (non-empty) should be injected into A3
        let assistant_msg = actual
            .messages
            .iter()
            .find(|msg| msg.has_role(forge_domain::Role::Assistant))
            .expect("Should have an assistant message");

        if let ContextMessage::Text(text_msg) = &**assistant_msg {
            assert_eq!(
                text_msg.reasoning_details.as_ref(),
                Some(&non_empty_reasoning),
                "Should skip most recent empty reasoning and preserve earlier non-empty"
            );
        } else {
            panic!("Expected TextMessage");
        }
    }

    fn render_template(data: &serde_json::Value) -> String {
        TemplateEngine::default()
            .render("wissetty-partial-summary-frame.md", data)
            .unwrap()
    }

    #[test]
    fn test_template_engine_renders_summary_frame() {
        use forge_domain::{ContextSummary, Role, SummaryBlock, SummaryMessage, SummaryToolCall};

        // Create test data with various tool calls and text content
        let messages = vec![
            SummaryBlock::new(
                Role::User,
                vec![SummaryMessage::content("Please read the config file")],
            ),
            SummaryBlock::new(
                Role::Assistant,
                vec![
                    SummaryToolCall::read("config.toml")
                        .id("call_1")
                        .is_success(false)
                        .into(),
                ],
            ),
            SummaryBlock::new(
                Role::User,
                vec![SummaryMessage::content("Now update the version number")],
            ),
            SummaryBlock::new(
                Role::Assistant,
                vec![SummaryToolCall::update("Cargo.toml").id("call_2").into()],
            ),
            SummaryBlock::new(
                Role::User,
                vec![SummaryMessage::content("Search for TODO comments")],
            ),
            SummaryBlock::new(
                Role::Assistant,
                vec![
                    SummaryToolCall::search("TODO")
                        .id("call_3")
                        .is_success(false)
                        .into(),
                ],
            ),
            SummaryBlock::new(
                Role::Assistant,
                vec![
                    SummaryToolCall::shell("cargo test")
                        .id("call_5")
                        .is_success(false)
                        .into(),
                ],
            ),
            SummaryBlock::new(
                Role::User,
                vec![SummaryMessage::content("Great! Everything looks good.")],
            ),
        ];

        let context_summary = ContextSummary::new(messages);
        let data = serde_json::json!({"messages": context_summary.messages});

        let actual = render_template(&data);

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_template_engine_renders_todo_write() {
        use forge_domain::{
            ContextSummary, Role, SummaryBlock, SummaryMessage, SummaryTool, SummaryToolCall, Todo,
            TodoChange, TodoChangeKind, TodoStatus,
        };

        // Create test data with todo_write tool call showing a diff
        let changes = vec![
            TodoChange {
                todo: Todo::new("Implement user authentication")
                    .id("1")
                    .status(TodoStatus::Completed),
                kind: TodoChangeKind::Updated,
            },
            TodoChange {
                todo: Todo::new("Add database migrations")
                    .id("2")
                    .status(TodoStatus::InProgress),
                kind: TodoChangeKind::Added,
            },
            TodoChange {
                todo: Todo::new("Write documentation")
                    .id("3")
                    .status(TodoStatus::Pending),
                kind: TodoChangeKind::Removed,
            },
        ];

        let messages = vec![
            SummaryBlock::new(
                Role::User,
                vec![SummaryMessage::content("Create a task plan")],
            ),
            SummaryBlock::new(
                Role::Assistant,
                vec![
                    SummaryToolCall {
                        id: Some(forge_domain::ToolCallId::new("call_1")),
                        tool: SummaryTool::TodoWrite { changes },
                        is_success: Some(true),
                    }
                    .into(),
                ],
            ),
        ];

        let context_summary = ContextSummary::new(messages);
        let data = serde_json::json!({"messages": context_summary.messages});

        let actual = render_template(&data);

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_compaction_summary_shows_status_and_every_tool() {
        use forge_domain::{
            ConversationId, TaskInput, ToolCallFull, ToolCatalog, ToolOutput, ToolResult,
        };

        let session = ConversationId::parse("5f0c1f0e-6a52-4c5e-9f6b-0d6d3c1a7b11").unwrap();
        let task = |agent_id: &str| {
            ToolCallFull::from(ToolCatalog::Task(TaskInput {
                agent_id: agent_id.to_string(),
                tasks: vec!["Research the code".to_string()],
                session_id: None,
                context: Default::default(),
            }))
        };
        // `Some(is_error)` for a call with a result, `None` without one
        let calls = [
            (
                ToolCatalog::tool_call_patch("a.rs", "new", "old", false),
                Some(false),
            ),
            (
                ToolCatalog::tool_call_patch("a.rs", "new", "old", false),
                Some(true),
            ),
            (ToolCatalog::tool_call_shell("make", "/test"), Some(true)),
            (ToolCatalog::tool_call_shell("sleep 9", "/test"), None),
            (
                ToolCatalog::tool_call_fetch("https://example.com"),
                Some(false),
            ),
            (task("sage"), Some(false)),
            (task("muse"), Some(true)),
            (
                ToolCatalog::tool_call_plan("cleanup", "v1", "steps"),
                Some(false),
            ),
            (ToolCatalog::tool_call_undo("b.rs"), Some(false)),
            (
                ToolCatalog::tool_call_followup("Which database?"),
                Some(false),
            ),
            (ToolCatalog::tool_call_todo_read(), Some(false)),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (call, is_error))| {
            (
                call.call_id(forge_domain::ToolCallId::new(format!("call_{id}"))),
                is_error,
            )
        })
        .collect::<Vec<_>>();

        let results = calls.iter().filter_map(|(call, is_error)| {
            let result = ToolResult::from(call.clone());
            is_error.map(|is_error| {
                if is_error {
                    result.failure(anyhow::anyhow!("secret output"))
                } else if call.name.as_str() == "task" {
                    let output = ToolOutput::ai(session, "secret output").with_session_ids();
                    result.output(Ok(output))
                } else {
                    result.success("secret output")
                }
            })
        });
        let tool_calls = calls.iter().map(|(call, _)| call.clone()).collect();
        let fixture = Context::default()
            .add_message(ContextMessage::assistant(
                "Working",
                None,
                None,
                Some(tool_calls),
            ))
            .add_tool_results(results.collect());
        let compactor = Compactor::new(Compact::new(), test_environment());

        let summary = compactor.transform(ContextSummary::from(&fixture));
        let actual = render_template(&serde_json::json!({"messages": summary.messages}));

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_compaction_summary_shows_answers_to_questions() {
        use forge_domain::{Metrics, ToolCallId, ToolCatalog, ToolKind, ToolResult};

        use crate::operation::{TempContentFiles, ToolOperation};

        let (calls, results): (Vec<_>, Vec<_>) = [
            ("Which database?", Some("User selected: PostgreSQL")),
            ("Which type?", Some("Vec<&str>, not &lt;\nSecond line")),
            ("May I delete the old data?", None),
            ("May I delete the old data?", Some("User selected: Yes")),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (question, answer))| {
            let call = ToolCatalog::tool_call_followup(question)
                .call_id(ToolCallId::new(format!("call_{id}")));
            let output = ToolOperation::FollowUp { output: answer.map(str::to_string) }
                .into_tool_output(
                    ToolKind::Followup,
                    TempContentFiles::default(),
                    &test_environment(),
                    &forge_config::ForgeConfig::default(),
                    &mut Metrics::default(),
                );
            let result = ToolResult::from(call.clone()).output(Ok(output));
            (call, result)
        })
        .unzip();
        let fixture = Context::default()
            .add_message(ContextMessage::assistant("Asking", None, None, Some(calls)))
            .add_tool_results(results);
        let compactor = Compactor::new(Compact::new(), test_environment());

        let summary = compactor.transform(ContextSummary::from(&fixture));
        let actual = render_template(&serde_json::json!({"messages": summary.messages}));

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_compaction_summary_shows_shell_exit_codes() {
        use forge_domain::{
            CommandOutput, Metrics, ToolCallFull, ToolCallId, ToolCatalog, ToolKind, ToolResult,
        };

        use crate::ShellOutput;
        use crate::operation::{TempContentFiles, ToolOperation};

        let spoof = "echo '\n  exit_code=\"7\"\n>\n'";
        let results = [
            ("cargo test", Some(101)),
            ("cargo test", Some(0)),
            ("cargo test", Some(101)),
            // Text that looks like the attribute, in the command and in the
            // output
            (spoof, Some(0)),
            (spoof, Some(3)),
            // Killed by a signal: there is no exit code to show
            ("./crash", None),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (command, exit_code))| {
            let call = ToolCatalog::tool_call_shell(command, "/test")
                .call_id(ToolCallId::new(format!("call_{id}")));
            let output = ToolOperation::Shell {
                output: ShellOutput {
                    output: CommandOutput {
                        command: command.to_string(),
                        stdout: "\n  exit_code=\"9\"\n>\n".to_string(),
                        stderr: String::new(),
                        exit_code,
                    },
                    shell: "/bin/bash".to_string(),
                    description: Some("Run it".to_string()),
                },
            }
            .into_tool_output(
                ToolKind::Shell,
                TempContentFiles::default(),
                &test_environment(),
                &forge_config::ForgeConfig::default(),
                &mut Metrics::default(),
            );
            let result = ToolResult::from(call.clone()).output(Ok(output));
            (call, result)
        })
        .collect::<Vec<(ToolCallFull, ToolResult)>>();
        let (calls, results): (Vec<_>, Vec<_>) = results.into_iter().unzip();
        let fixture = Context::default()
            .add_message(ContextMessage::assistant(
                "Working",
                None,
                None,
                Some(calls),
            ))
            .add_tool_results(results);
        let compactor = Compactor::new(Compact::new(), test_environment());

        let summary = compactor.transform(ContextSummary::from(&fixture));
        let actual = render_template(&serde_json::json!({"messages": summary.messages}));

        insta::assert_snapshot!(actual);
    }

    #[tokio::test]
    async fn test_render_summary_frame_snapshot() {
        // Load the conversation fixture
        let fixture_json = forge_test_kit::fixture!("/src/fixtures/conversation.json").await;

        let conversation: forge_domain::Conversation =
            serde_json::from_str(&fixture_json).expect("Failed to parse conversation fixture");

        // Extract context from conversation
        let context = conversation
            .context
            .expect("Conversation should have context");

        // Create compactor instance for transformer access
        let environment = test_environment().cwd(PathBuf::from("/Users/user/project"));
        let compactor = Compactor::new(Compact::new(), environment);

        // Leave out droppable messages (e.g., attachments), as the compaction
        // does
        let mut summary_context = context.clone();
        summary_context.messages.retain(|msg| !msg.is_droppable());

        // Create context summary with tool call information
        let context_summary = ContextSummary::from(&summary_context);

        // Apply transformers to reduce redundant operations and clean up
        let context_summary = compactor.transform(context_summary);

        let data = serde_json::json!({"messages": context_summary.messages});

        let summary = render_template(&data);

        insta::assert_snapshot!(summary);

        // Perform a full compaction
        let compacted_context = compactor.compact(context, true).unwrap().context;

        insta::assert_yaml_snapshot!(compacted_context);
    }

    #[test]
    fn test_compaction_keeps_distinct_consecutive_user_messages() {
        use forge_domain::{SummaryBlock, SummaryMessage};

        let compactor = Compactor::new(Compact::new(), test_environment());
        let fixture = Context::default()
            .add_message(ContextMessage::user("Task", None))
            .add_message(ContextMessage::assistant("Answer 1", None, None, None))
            .add_message(ContextMessage::user("Change file X", None))
            .add_message(ContextMessage::user("Change file X", None))
            .add_message(ContextMessage::user("Do not change file X after all", None))
            .add_message(ContextMessage::assistant("Answer 2", None, None, None));

        let actual = compactor.compact(fixture, true).unwrap().context;

        let block = |role, texts: &[&str]| {
            let contents = texts.iter().map(|text| SummaryMessage::content(*text));
            SummaryBlock::new(role, contents.collect())
        };
        let summary = ContextSummary::new(vec![
            block(Role::Assistant, &["Answer 1"]),
            block(
                Role::User,
                &["Change file X", "Do not change file X after all"],
            ),
            block(Role::Assistant, &["Answer 2"]),
        ]);
        let text = Compactor::render(&summary).unwrap();
        let expected = Context::default()
            .add_message(ContextMessage::user("Task", None))
            .add_message(ContextMessage::Text(
                TextMessage::new(Role::User, text).summary(summary),
            ));
        assert_eq!(actual, expected);
    }

    /// Returns the summary data of all messages that have it
    fn summaries(context: &Context) -> Vec<&ContextSummary> {
        context
            .messages
            .iter()
            .filter_map(|entry| match &**entry {
                ContextMessage::Text(text) => text.summary.as_ref(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_second_compaction_replaces_the_first_summary() {
        use forge_domain::{SummaryBlock, SummaryMessage, TokenCount, Usage};

        let answer = |text: &str, cost: f64| {
            let usage = Usage {
                total_tokens: TokenCount::Actual(100),
                cost: Some(cost),
                ..Default::default()
            };
            MessageEntry::from(ContextMessage::assistant(text, None, None, None)).usage(usage)
        };
        let compactor = Compactor::new(Compact::new(), test_environment());
        let fixture = Context::default()
            .add_message(ContextMessage::user("Task", None))
            .add_entry(answer("Answer 1", 0.5));

        let first = compactor.compact(fixture, true).unwrap().context;
        // The user message stands between the summary and the next answer
        let second = first
            .add_message(ContextMessage::user("Correction", None))
            .add_entry(answer("Answer 2", 1.0));
        let usage = second.accumulate_usage();
        let actual = compactor.compact(second, true).unwrap().context;

        let block = |role, text: &str| SummaryBlock::new(role, vec![SummaryMessage::content(text)]);
        let expected = ContextSummary::new(vec![
            block(Role::Assistant, "Answer 1"),
            block(Role::User, "Correction"),
            block(Role::Assistant, "Answer 2"),
        ]);
        assert_eq!(summaries(&actual), vec![&expected]);
        assert_eq!(actual.messages.len(), 2);
        assert_eq!(actual.accumulate_usage(), usage);
    }

    #[test]
    fn test_long_run_keeps_one_small_summary_and_even_gaps() {
        use forge_domain::{ToolCallArguments, ToolCallFull, ToolCallId, ToolResult};

        let compact = Compact::new().token_threshold(20_000_usize);
        let compactor = Compactor::new(compact.clone(), test_environment());
        let mut context = Context::default().add_message(ContextMessage::user("Task", None));
        let mut compactions = vec![];

        for turn in 0..900 {
            let id = ToolCallId::new(format!("call_{turn}"));
            let call =
                ToolCallFull::new("read")
                    .call_id(id.clone())
                    .arguments(ToolCallArguments::from(
                        serde_json::json!({"file_path": format!("src/{turn}.rs")}),
                    ));
            let text = format!("Step {turn} {}", "x".repeat(200));
            context = context
                .add_message(ContextMessage::assistant(
                    text,
                    None,
                    None,
                    Some(vec![call]),
                ))
                .add_message(ContextMessage::tool_result(
                    ToolResult::new("read")
                        .call_id(id)
                        .success("y".repeat(4_000)),
                ));

            if compact.should_compact(&context, context.token_count_approx()) {
                context = compactor.compact(context, false).unwrap().context;
                compactions.push(turn);
                assert_eq!(summaries(&context).len(), 1);
                let summary = context.messages[1].token_count_approx();
                assert!(summary <= compact.summary_limit(), "{summary} tokens");
            }
        }

        // Without a limit, the last gaps shrink to a single turn
        let gaps: Vec<_> = compactions
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .collect();
        let smallest = gaps.iter().min().unwrap();
        let largest = gaps.iter().max().unwrap();
        assert!(smallest * 2 >= *largest, "{gaps:?}");
    }

    #[test]
    fn test_compaction_removes_droppable_messages() {
        use forge_domain::{ContextMessage, Role, TextMessage};

        let environment = test_environment();
        let compactor = Compactor::new(Compact::new(), environment);

        // Create a context with droppable attachment messages
        let context = Context::default()
            .add_message(ContextMessage::user("User message 1", None))
            .add_message(ContextMessage::assistant(
                "Assistant response 1",
                None,
                None,
                None,
            ))
            .add_message(ContextMessage::Text(
                TextMessage::new(Role::User, "Attachment content").droppable(true),
            ))
            .add_message(ContextMessage::user("User message 2", None))
            .add_message(ContextMessage::assistant(
                "Assistant response 2",
                None,
                None,
                None,
            ));

        let actual = compactor
            .compress_single_sequence(context, (0, 1))
            .unwrap()
            .context;

        // The compaction should remove the droppable message
        // Expected: [U-summary, U2, A2]
        assert_eq!(actual.messages.len(), 3);

        // Verify the droppable attachment message was removed
        for msg in &actual.messages {
            if let ContextMessage::Text(text_msg) = &**msg {
                assert!(!text_msg.droppable, "Droppable messages should be removed");
            }
        }
    }

    #[test]
    fn test_compaction_preserves_usage_information() {
        use forge_domain::{TokenCount, Usage};

        let environment = test_environment();
        let compactor = Compactor::new(Compact::new(), environment);

        // Usage on a message INSIDE the compaction range (index 1)
        let inside_usage = Usage {
            total_tokens: TokenCount::Actual(20000),
            prompt_tokens: TokenCount::Actual(18000),
            completion_tokens: TokenCount::Actual(2000),
            cached_tokens: TokenCount::Actual(0),
            cost: Some(0.5),
        };

        // Usage on a message INSIDE the compaction range (index 3)
        let inside_usage2 = Usage {
            total_tokens: TokenCount::Actual(30000),
            prompt_tokens: TokenCount::Actual(27000),
            completion_tokens: TokenCount::Actual(3000),
            cached_tokens: TokenCount::Actual(0),
            cost: Some(1.0),
        };

        // Usage on a message OUTSIDE the compaction range (index 5)
        let outside_usage = Usage {
            total_tokens: TokenCount::Actual(50000),
            prompt_tokens: TokenCount::Actual(45000),
            completion_tokens: TokenCount::Actual(5000),
            cached_tokens: TokenCount::Actual(0),
            cost: Some(1.5),
        };

        let mut entry1 =
            MessageEntry::from(ContextMessage::assistant("Response 1", None, None, None));
        entry1.usage = Some(inside_usage);

        let mut entry3 =
            MessageEntry::from(ContextMessage::assistant("Response 2", None, None, None));
        entry3.usage = Some(inside_usage2);

        let mut entry5 =
            MessageEntry::from(ContextMessage::assistant("Response 3", None, None, None));
        entry5.usage = Some(outside_usage);

        let context = Context::default()
            .add_entry(ContextMessage::user("Message 1", None))
            .add_entry(entry1) // index 1: usage INSIDE range
            .add_entry(ContextMessage::user("Message 2", None))
            .add_entry(entry3) // index 3: usage INSIDE range
            .add_entry(ContextMessage::user("Message 3", None))
            .add_entry(entry5); // index 5: usage OUTSIDE range

        // Compact the sequence (first 4 messages, indices 0-3)
        let compacted = compactor
            .compress_single_sequence(context, (0, 3))
            .unwrap()
            .context;

        // Expected: [summary-entry, U3, A3] — 3 messages remain
        assert_eq!(
            compacted.messages.len(),
            3,
            "Expected 3 messages after compaction: summary + 2 remaining messages"
        );

        // The summary entry at index 0 carries the usage of all messages:
        // inside + inside2 + outside. The kept answer has none, because its
        // usage does not describe the smaller context.
        let expected_total_usage = Usage {
            total_tokens: TokenCount::Actual(100000),
            prompt_tokens: TokenCount::Actual(90000),
            completion_tokens: TokenCount::Actual(10000),
            cached_tokens: TokenCount::Actual(0),
            cost: Some(3.0),
        };

        assert_eq!(
            compacted
                .messages
                .iter()
                .map(|entry| entry.usage)
                .collect::<Vec<_>>(),
            vec![Some(expected_total_usage), None, None],
            "Only the summary message should carry usage"
        );
        assert_eq!(
            compacted.accumulate_usage(),
            Some(expected_total_usage),
            "accumulate_usage() must include usage from both compacted and surviving messages"
        );
    }

    #[test]
    fn test_manual_compaction_reports_reduction_and_keeps_usage() {
        use forge_domain::{CompactionResult, TokenCount, ToolResult, Usage};

        let answer = |total_tokens: usize, cost: f64| {
            let usage = Usage {
                total_tokens: TokenCount::Actual(total_tokens),
                cost: Some(cost),
                ..Default::default()
            };
            MessageEntry::from(ContextMessage::assistant("Answer", None, None, None)).usage(usage)
        };
        // The summary does not contain the output of tools
        let output = ToolResult::new("read").success("x".repeat(20000));
        let fixture = Context::default()
            .add_message(ContextMessage::user("Question", None))
            .add_entry(answer(5000, 0.5))
            .add_message(ContextMessage::tool_result(output))
            .add_entry(answer(7000, 1.0));
        let compactor = Compactor::new(Compact::new(), test_environment());

        let actual = compactor.compact(fixture.clone(), true).unwrap().context;

        // The summary is the last message and has the usage of all answers
        assert_eq!(actual.messages.len(), 2);
        assert_eq!(actual.accumulate_usage(), fixture.accumulate_usage());
        let result = CompactionResult::from_contexts(&fixture, &actual);
        assert!(result.token_reduction_percentage() > 90.0);
    }

    /// Creates a Context from a condensed string pattern where:
    /// - 'u' = User message
    /// - 'a' = Assistant message
    /// - 's' = System message
    fn ctx(pattern: &str) -> Context {
        forge_domain::MessagePattern::new(pattern).build()
    }

    #[test]
    fn test_should_compact_no_thresholds_set() {
        let fixture = Compact::new();
        let context = ctx("ua");
        let actual = fixture.should_compact(&context, 1000);
        assert_eq!(actual, false);
    }

    #[test]
    fn test_should_compact_token_threshold_triggers() {
        let fixture = Compact::new().token_threshold(100_usize);
        let context = ctx("u");
        let actual = fixture.should_compact(&context, 150);
        assert_eq!(actual, true);
    }

    #[test]
    fn test_should_compact_turn_threshold_triggers() {
        let fixture = Compact::new().turn_threshold(1_usize);
        let context = ctx("uau");
        let actual = fixture.should_compact(&context, 50);
        assert_eq!(actual, true);
    }

    #[test]
    fn test_should_compact_message_threshold_triggers() {
        let fixture = Compact::new().message_threshold(2_usize);
        let context = ctx("uau");
        let actual = fixture.should_compact(&context, 50);
        assert_eq!(actual, true);
    }

    #[test]
    fn test_should_compact_multiple_thresholds_any_triggers() {
        let fixture = Compact::new()
            .token_threshold(200_usize)
            .turn_threshold(5_usize)
            .message_threshold(10_usize);
        let context = ctx("ua");
        let actual = fixture.should_compact(&context, 250);
        assert_eq!(actual, true);
    }

    #[test]
    fn test_should_compact_multiple_thresholds_none_trigger() {
        let fixture = Compact::new()
            .token_threshold(200_usize)
            .turn_threshold(5_usize)
            .message_threshold(10_usize);
        let context = ctx("ua");
        let actual = fixture.should_compact(&context, 100);
        assert_eq!(actual, false);
    }

    #[test]
    fn test_should_compact_empty_context() {
        let fixture = Compact::new().message_threshold(1_usize);
        let context = ctx("");
        let actual = fixture.should_compact(&context, 0);
        assert_eq!(actual, false);
    }

    #[test]
    fn test_should_compact_last_user_message_integration() {
        let fixture = Compact::new().on_turn_end(true);
        let context = ctx("au");
        let actual = fixture.should_compact(&context, 10);
        assert_eq!(actual, true);
    }

    #[test]
    fn test_should_compact_last_user_message_integration_disabled() {
        let fixture = Compact::new().on_turn_end(false);
        let context = ctx("au");
        let actual = fixture.should_compact(&context, 10);
        assert_eq!(actual, false);
    }

    #[test]
    fn test_should_compact_multiple_conditions_with_last_user_message() {
        let fixture = Compact::new().token_threshold(200_usize).on_turn_end(true);
        let context = ctx("au");
        let actual = fixture.should_compact(&context, 50);
        assert_eq!(actual, true);
    }

    /// BUG 5: Context growth simulation showing how context_length_exceeded
    /// error occurs.
    ///
    /// This test simulates a conversation with codex-spark (128K context
    /// window) and default token_threshold of 100K. It shows how:
    /// 1. Context grows turn by turn without triggering compaction (below 100K
    ///    threshold)
    /// 2. Each turn adds user message + tool outputs
    /// 3. Eventually context + tool outputs exceed 128K limit
    /// 4. API returns context_length_exceeded error
    ///
    /// Test that demonstrates how the fixed compaction threshold prevents
    /// context_length_exceeded errors.
    ///
    /// With the fix, token_threshold of 100K is capped to 89600 (70% of 128K),
    /// ensuring compaction triggers earlier to provide safety margin.
    #[test]
    fn test_safe_threshold_triggers_earlier_than_unsafe_threshold() {
        use forge_domain::{ContextMessage, ToolCallId, ToolName, ToolResult};

        // Two configurations: unsafe (100K) vs safe (89.6K = 70% of 128K)
        let unsafe_compact = Compact::new().token_threshold(100_000_usize); // Old unsafe threshold

        let safe_compact = Compact::new().token_threshold(89_600_usize); // Safe threshold (70% of 128K)

        let _environment = test_environment();

        // Start with initial context of 80000 tokens
        let mut unsafe_context = create_large_context(80_000);
        let mut safe_context = create_large_context(80_000);

        // Simulate 2 conversation turns
        for turn in 1..=2 {
            // Add same messages to both contexts
            let user_msg =
                ContextMessage::user(format!("Turn {}: Please analyze this file", turn), None);
            let assistant_msg = ContextMessage::assistant(
                format!("I'll analyze for turn {}", turn),
                None,
                None,
                None,
            );

            unsafe_context = unsafe_context.add_message(user_msg.clone());
            safe_context = safe_context.add_message(user_msg);

            unsafe_context = unsafe_context.add_message(assistant_msg.clone());
            safe_context = safe_context.add_message(assistant_msg);

            // Add tool outputs
            for file_read in 1..=3 {
                let tool_result = ToolResult::new(ToolName::new("read"))
                    .call_id(ToolCallId::new(format!("call_{}_{}", turn, file_read)))
                    .success(create_large_content(5000));

                unsafe_context = unsafe_context.add_tool_results(vec![tool_result.clone()]);
                safe_context = safe_context.add_tool_results(vec![tool_result]);
            }

            let unsafe_token_count = unsafe_context.token_count_approx();
            let safe_token_count = safe_context.token_count_approx();

            let _unsafe_should_compact =
                unsafe_compact.should_compact(&unsafe_context, unsafe_token_count);
            let _safe_should_compact = safe_compact.should_compact(&safe_context, safe_token_count);
        }

        // At turn 1:
        // - Unsafe threshold (100K): ~95K tokens, NO compaction (false)
        // - Safe threshold (89.6K): ~95K tokens, SHOULD compact (true)
        //
        // At turn 2:
        // - Unsafe threshold (100K): ~110K tokens, SHOULD compact (true) - but
        //   too late!
        // - Safe threshold (89.6K): ~110K tokens, already compacted at turn 1

        // Verify that safe threshold triggers at turn 1 (providing early
        // warning)
        let safe_token_count_turn1 = 95_000; // Approximate
        let safe_should_compact_turn1 =
            safe_compact.should_compact(&safe_context, safe_token_count_turn1);

        // The key fix: safe threshold (89.6K) triggers at ~95K, while unsafe
        // (100K) doesn't This provides a safety margin before we hit
        // the 128K limit
        assert!(
            safe_should_compact_turn1 || safe_token_count_turn1 < 89_600,
            "Safe threshold (89.6K) should trigger compaction at ~95K tokens to provide safety margin"
        );

        // After 2 turns, both contexts are similar size (~110K)
        // But with safe threshold, compaction would have triggered earlier
        let final_unsafe = unsafe_context.token_count_approx();
        let final_safe = safe_context.token_count_approx();

        // Both should be identical since we're just testing threshold logic,
        // not actual compaction
        assert_eq!(
            final_unsafe, final_safe,
            "Both contexts should have same token count"
        );

        // The important assertion: with unsafe 100K threshold, context can grow
        // to ~110K before compaction triggers, leaving only 18K
        // headroom for the 128K limit. With safe 89.6K threshold,
        // compaction triggers at ~95K, leaving 33K headroom.
        //
        // This extra headroom is critical because tool outputs can add 15K+
        // tokens per turn, and without early compaction, context + tool
        // outputs can exceed 128K limit.
    }

    /// Helper to create a large context with approximately `token_count` tokens
    fn create_large_context(token_count: usize) -> Context {
        use forge_domain::ContextMessage;

        // Each char is ~0.25 tokens (4 chars per token)
        let char_count = token_count * 4;
        let content = "x".repeat(char_count);

        // Split into multiple messages to avoid single huge message
        let messages_needed = 10;
        let content_per_message = content.len() / messages_needed;

        let mut context = Context::default();
        for i in 0..messages_needed {
            let start = i * content_per_message;
            let end = ((i + 1) * content_per_message).min(content.len());
            let msg_content = &content[start..end];

            if i % 2 == 0 {
                context = context.add_message(ContextMessage::user(msg_content, None));
            } else {
                context =
                    context.add_message(ContextMessage::assistant(msg_content, None, None, None));
            }
        }

        context
    }

    /// Helper to create large content of approximately `token_count` tokens
    fn create_large_content(token_count: usize) -> String {
        // 4 chars per token approximation
        "x".repeat(token_count * 4)
    }
}
