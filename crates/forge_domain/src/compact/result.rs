use derive_setters::Setters;
use serde::{Deserialize, Serialize};

use crate::Context;

/// Contains metrics related to context compaction
/// This struct provides information about the compaction operation
/// such as the original and compacted token counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Setters)]
#[setters(strip_option, into)]
pub struct CompactionResult {
    /// Number of tokens in the original context
    pub original_tokens: usize,
    /// Number of tokens after compaction
    pub compacted_tokens: usize,
    /// Number of messages in the original context
    pub original_messages: usize,
    /// Number of messages after compaction
    pub compacted_messages: usize,
    /// Why the summary has no new notes of the model, if they were asked for
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_notes: Option<String>,
}

impl CompactionResult {
    /// Create a new CompactionResult with the specified metrics
    pub fn new(
        original_tokens: usize,
        compacted_tokens: usize,
        original_messages: usize,
        compacted_messages: usize,
    ) -> Self {
        Self {
            original_tokens,
            compacted_tokens,
            original_messages,
            compacted_messages,
            missing_notes: None,
        }
    }

    /// Measures a compaction by comparing the context before and after it.
    ///
    /// Both token counts are approximated from the messages. The usage reported
    /// by the provider is not used: it also covers the tool definitions, and a
    /// message that was kept still has the usage from before the compaction.
    ///
    /// # Arguments
    ///
    /// * `original` - The context before the compaction
    /// * `compacted` - The context after the compaction
    pub fn from_contexts(original: &Context, compacted: &Context) -> Self {
        Self::new(
            original.token_count_approx(),
            compacted.token_count_approx(),
            original.messages.len(),
            compacted.messages.len(),
        )
    }

    /// Returns a text for the user if the notes of the model are missing.
    pub fn warning(&self) -> Option<String> {
        let reason = self.missing_notes.as_ref()?;
        Some(format!(
            "The summary was made without the model, because {reason}"
        ))
    }

    /// Calculate the percentage reduction in tokens
    pub fn token_reduction_percentage(&self) -> f64 {
        if self.original_tokens == 0 || self.compacted_tokens == 0 {
            return 0.0;
        }
        ((self.original_tokens.saturating_sub(self.compacted_tokens)) as f64
            / self.original_tokens as f64)
            * 100.0
    }

    /// Calculate the percentage reduction in messages
    pub fn message_reduction_percentage(&self) -> f64 {
        if self.original_messages == 0 || self.compacted_messages == 0 {
            return 0.0;
        }
        ((self
            .original_messages
            .saturating_sub(self.compacted_messages)) as f64
            / self.original_messages as f64)
            * 100.0
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{ContextMessage, MessageEntry, TokenCount, Usage};

    fn usage(total_tokens: usize) -> Usage {
        Usage {
            total_tokens: TokenCount::Actual(total_tokens),
            ..Default::default()
        }
    }

    fn answer(tokens: usize, total_tokens: usize) -> MessageEntry {
        MessageEntry::from(ContextMessage::assistant(
            "a".repeat(tokens * 4),
            None,
            None,
            None,
        ))
        .usage(usage(total_tokens))
    }

    fn summary(tokens: usize, total_tokens: usize) -> MessageEntry {
        MessageEntry::from(ContextMessage::user("s".repeat(tokens * 4), None))
            .usage(usage(total_tokens))
    }

    #[test]
    fn test_from_contexts_with_summary_as_last_message() {
        let original = Context::default()
            .add_entry(answer(400, 5000))
            .add_entry(answer(600, 7000));
        let compacted = Context::default().add_entry(summary(100, 12000));

        let actual = CompactionResult::from_contexts(&original, &compacted);
        let expected = CompactionResult::new(1000, 100, 2, 1);

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_from_contexts_with_kept_answer_as_last_message() {
        let original = Context::default()
            .add_entry(answer(800, 5000))
            .add_entry(answer(200, 7000));
        let compacted = Context::default()
            .add_entry(summary(100, 5000))
            .add_entry(answer(200, 7000));

        let actual = CompactionResult::from_contexts(&original, &compacted);
        let expected = CompactionResult::new(1000, 300, 2, 2);

        assert_eq!(actual, expected);
    }

    #[test]
    fn test_from_contexts_with_nothing_to_compact() {
        let fixture = Context::default().add_entry(answer(200, 7000));

        let actual = CompactionResult::from_contexts(&fixture, &fixture);
        let expected = CompactionResult::new(200, 200, 1, 1);

        assert_eq!(actual, expected);
        assert_eq!(actual.token_reduction_percentage(), 0.0);
    }

    #[test]
    fn test_token_reduction_percentage() {
        let result = CompactionResult::new(1000, 500, 20, 10);
        assert_eq!(result.token_reduction_percentage(), 50.0);

        // Edge case: no original tokens
        let result = CompactionResult::new(0, 0, 20, 10);
        assert_eq!(result.token_reduction_percentage(), 0.0);

        // Edge case: no compacted tokens
        let result = CompactionResult::new(1000, 0, 20, 0);
        assert_eq!(result.token_reduction_percentage(), 0.0);
    }

    #[test]
    fn test_message_reduction_percentage() {
        let result = CompactionResult::new(1000, 500, 20, 10);
        assert_eq!(result.message_reduction_percentage(), 50.0);

        // Edge case: no original messages
        let result = CompactionResult::new(1000, 500, 0, 0);
        assert_eq!(result.message_reduction_percentage(), 0.0);

        // Edge case: no compacted messages
        let result = CompactionResult::new(1000, 0, 20, 0);
        assert_eq!(result.message_reduction_percentage(), 0.0);
    }
}
