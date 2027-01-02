# Answers that were cut off, blocked or broken

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#503](https://github.com/aigentist/wissetty/issues/503), [#513](https://github.com/aigentist/wissetty/pull/513)

## Decision

The adapters of Gemini and Amazon Bedrock assign every known finish reason to a cut-off answer, a blocked answer or an error. A reason that Wissetty does not know counts as a normal end and is logged as a warning.

With every provider, a turn ends with an error when an answer reached the token limit without text, reasoning or a tool call. An answer with only reasoning may continue once.

## Reasons

- Without a finish reason the agent would send the request again, and an error would break every answer as soon as a provider adds a harmless reason.
- An empty answer would become a message without content, which Bedrock rejects.
- Providers that get the reasoning back can continue after an answer with only reasoning. For Claude it is dropped from the next request, so the same request could repeat up to `max_requests_per_turn` times.
- An answer that ends with a full context window and has text continues like every cut-off answer. The next request is compacted first, refused by the provider with a visible error, or answered without text, which ends the turn. It is never the same request, because the text is part of it.

## Rejected

- **A separate finish reason for a full context window:** every place that reads finish reasons would have to handle it, and it covers no case that the rules above leave open.
