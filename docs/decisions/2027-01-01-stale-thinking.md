# Thinking that no longer matches the conversation is left out

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#487](https://github.com/aigentist/wissetty/issues/487)

## Decision

A conversation stores how many messages at its start have stale reasoning: reasoning made for another system prompt, other tools or other earlier messages. Requests to Claude models from version 5.1 on leave this reasoning out. Text, tool calls and results stay.

The number moves behind the last answer when

- the system prompt or the tools change, for example with another agent. Another order of the tools does not count, because requests sort them,
- a compaction replaces messages, also during a turn,
- a new prompt removes an earlier terminal excerpt.

**Rule:** code that changes or removes a stored message before an answer must call `Context::mark_reasoning_stale` after the change.

Images of tool results are sent directly behind the results of their round of tool calls, so that they keep their place in later requests.

## Reasons

- These models sign a thinking block together with everything before it. Anthropic documents an error 400 when that has changed, and none when the oldest or all blocks are left out. A block between others must not be missing, so one number is enough.
- Images at the end of each request moved with every answer. This changed the messages before later thinking and the prefix for the prompt cache of every provider.

## Rejected

- A fingerprint of the prefix for each answer: only few places change the history.
- Deleting the stored reasoning: older models and other providers still accept it.
- Postponing a compaction to the end of the turn: a long turn could exceed the context window.
- The beta setting of Anthropic that drops such blocks on the server: it needs a beta header, and leaving the blocks out does not.

## Consequences

- After such a change, the model continues without its earlier thinking. The answers and tool results remain.
- A conversation that was changed before this version has no number. Another change, such as a compaction, repairs it.
