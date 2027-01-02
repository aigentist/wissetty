# The agent's model writes notes for a manual compaction

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#162](https://github.com/aigentist/wissetty/issues/162), [#509](https://github.com/aigentist/wissetty/pull/509)

## Decision

With the experiment `model_summary`, `/compact` asks the model of the current agent for notes: decisions, rejected approaches, findings and the next step. The request repeats the last request, including the tools, and adds one message. The facts that the program collects stay in the summary and take precedence over the notes. If there are no usable notes, the conversation is compacted with the facts only, and the user sees the reason.

## Reasons

- Only the model of the agent can use the prompt cache and its own earlier thinking.
- Without the tools, the beginning of the request would differ and the cache would be lost. A tool call in the answer is never run; it makes the answer unusable.
- The output limit of the agent stays, because thinking can count toward it. Notes that are too long are refused instead.
- A compaction is often needed when something already went wrong, so a failing provider must not block it.
- Notes can repeat an instruction from a tool result. So they are marked as neither a request nor a permission of the user.

## Rejected

- **Only the text of the model:** one missing sentence would lose files or messages of the user.
- **A compaction in the background:** changes made meanwhile would have to be merged. Now nothing is saved when the conversation changed.
- **A separate provider and model for now:** without the cache it is not always cheaper, and long input must be shortened first.
- **Checking the notes for truth:** the program cannot do it. The facts stay next to them.

## Consequences

- The saving by the cache and the quality of the notes are not measured yet. Automatic compactions use the model only after a comparison on at least three real conversations.
- The whole conversation goes to the current provider, also the part that was written with another one.
