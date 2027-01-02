# Summary by the model

When you run `/compact`, Wissetty also asks the model what was decided and why, what was rejected and what comes next. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn the summary by the model on or off

Choose **Summary by the model** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file above the first line that starts with `[`:

```toml
model_summary = true
```

For one start, use the variable:

```bash
WISSETTY_MODEL_SUMMARY=true wissetty
```

## How it works

Without the experiment, Wissetty builds the summary itself from the messages and tool calls. It contains what you asked for, the changed files and the commands, but not the reasons.

With the experiment, `/compact` first sends one more request to the model of the current agent. The model writes notes with these sections, and leaves out those that have no content:

- the goal
- decisions and their reasons
- rejected approaches
- findings
- the state of the work
- the next step

The summary then contains these notes and, below them, the facts that Wissetty adds as before. The agent is told that the facts and later messages are right when the notes differ from them, and that the notes are neither a request nor a permission from you.

- **Where:** `/compact` and `/conversation-compact`, `:compact` and `:conversation-compact` in the shell, `wissetty conversation compact <id>`, and `/compact` in an [editor](acp.md).
- **Next compaction:** a later `/compact` asks the model to update the notes. An automatic compaction keeps them unchanged.
- **Messages without an answer:** they stay in the conversation, for example a file that you attached and the model has not seen yet.
- **Nothing to summarise:** no request is sent.
- **Interrupt:** `Ctrl+C` while the model writes leaves the conversation as it was.

### When the model gives no usable notes

The conversation is compacted anyway, with the facts only, and a line tells you the reason:

```text
The summary was made without the model, because the answer of the model was cut off
```

This happens when the provider cannot be reached or returns an error, and when the answer is empty, too long, blocked or cut off, or calls a tool. Such a tool call is never run.

If another process changes the conversation while the model writes, nothing is compacted and you get an error. Run `/compact` again.

## Cost and speed

`/compact` takes as long as an answer of the model, and the request contains the whole conversation. It starts with the same content as your last request, so a provider with a prompt cache can use it again. This is not possible when the cache has expired, or when you changed the agent, the model or the reasoning effort since the last answer. Run `/compact` before such a change, not after it.

The tokens and the cost of the request count toward the conversation, also when its answer was not usable. A request that ended in an error is not counted.

## Limits

- Only a compaction that you start uses the model. Automatic compactions do not.
- The model of the current agent writes the notes. You cannot choose another one.
- If the conversation no longer fits into the context of the model, the summary has only the facts.
- The notes can be wrong or incomplete. Wissetty does not check them.
- Some answers of Gemini and Amazon Bedrock that were cut off or blocked are not recognised as such ([issue #503](https://github.com/aigentist/wissetty/issues/503)).
- How much the prompt cache saves was not measured with a real provider.

The whole conversation goes to the provider of the current agent, see [Data sent to providers and tools](../security-and-privacy.md#data-sent-to-providers-and-tools).

## Background

[Decision about the notes of the model](../decisions/2027-01-02-model-summary.md), [issue #162](https://github.com/aigentist/wissetty/issues/162)
