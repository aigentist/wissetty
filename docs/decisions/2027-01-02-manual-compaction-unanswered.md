# Manual compaction keeps messages without an answer

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#502](https://github.com/aigentist/wissetty/issues/502)

## Decision

- `/compact` keeps messages that the model has not answered yet in full in the conversation, such as a prompt with its attached file. Both compactions now follow the same rule.
- The rest of [0015](0015-2026-12-28-compaction-reaches-the-limit.md) stays: `/compact` uses `retention_window`, but not `eviction_window`.

[Configuration](../configuration.md#compact-shorten-long-conversations) describes the settings.

## Reasons

- After an interruption or an error of the provider, `/compact` removed an attached file that the model had never seen, without a word to the user.

## Rejected

- **Keeping only the attachments:** the prompt that they belong to could still be summarised.

## Consequences

- After an interruption during tool calls, the last calls and their results stay in full, so `/compact` can free less than before.
