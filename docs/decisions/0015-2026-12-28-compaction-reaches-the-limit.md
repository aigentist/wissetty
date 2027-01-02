# 0015: The compaction runs before each request and aims below the token limit

- **Date:** 2026-12-28
- **Status:** replaced by [Manual compaction keeps messages without an answer](2027-01-02-manual-compaction-unanswered.md)
- **Source:** [#233](https://github.com/aigentist/wissetty/issues/233)

## Decision

- The limits are checked before each request, when the results of the last tool calls are part of the context. The check after an answer is gone.
- `eviction_window` is the usual share, not a maximum. If the context would stay at or above `token_threshold`, the share grows in steps of a tenth until the context is below the limit or everything that may be summarised is summarised. `0` still turns the automatic compaction off.
- `retention_window` stays a hard limit, and `/compact` uses only this window. An automatic compaction also never summarises messages that the model has not answered yet.
- After a compaction only an estimate of the size exists. It is multiplied by the ratio of the counted to the estimated tokens before the compaction.
- The rest of [0008](0008-2026-12-27-compaction-windows.md) stays: the default share is 0.5, and a result is kept only if it lowers the value that reached its limit by at least a tenth of that limit. `on_turn_end` is not restricted. For tokens, the tenth is counted in estimated tokens.

[Configuration](../configuration.md#compact-shorten-long-conversations) describes the settings.

## Reasons

- Subagents reached 242,000 of 262,000 tokens with a limit of 100,000. The results of one step reached the model without a check, and a small share freed too little, so the compaction was postponed again and again.
- One check before the request sees everything that the check after the answer saw, and the new results too.
- The estimate can be far too low, about 140,000 for 249,000 reported tokens. Compared with the limit directly, it would end the compaction too early.
- Without the rule for unanswered messages, a `retention_window` of 0 would remove file contents before the model has read them, and it would read them again.

## Rejected

- **Keeping the check after the answer as well:** a second mechanism without a use.
- **Scaling the tenth like the size:** the ratio also contains the system prompt and the tool definitions. With an unreachable limit, a compaction would follow after nearly every answer.
- **A setting for the target size:** `token_threshold` is the target.

## Consequences

- When the limit cannot be reached, for example with a large system prompt, a compaction summarises all it may and waits until it can free a tenth of the limit again.
- The results of one step are always sent in full, so a single step can still exceed the limit, or the window of the model.
- New messages are counted with the plain estimate until the next answer. If it is too low, a request can exceed the limit: in a test with 1.7 times as many reported as estimated tokens, requests reached 105,000 tokens with a limit of 100,000.
- The size after a compaction can be off until the next answer. If it was too low, the next request compacts again.
