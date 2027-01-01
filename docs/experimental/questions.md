# Questions during the work

The agent can ask you a question while it works and continues with your answer. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn questions on or off

For one start:

```bash
WISSETTY_ASK_USER=true wissetty
```

Permanently, choose **Questions during the work** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
ask_user = true
```

The built-in agents `wissetty`, `muse` and `sage` then have the tool `ask_user`. In [your own agents](../customization.md#define-an-agent), also in a changed copy of a built-in one, add `ask_user` to `tools`.

## How it works

When a decision is yours, the agent stops and shows a question with options:

```text
● Question Which database?

Which database? ❯
▌ SQLite (recommended) – One file, no server
▌ Postgres
▌ Type your own answer…
```

- **Choose:** move with the arrow keys and press `Enter`. If the agent allows several answers, mark them with `Tab` first.
- **Read long options:** if the terminal is too narrow for the question or an option, a panel next to the list shows the whole question and the focused option. Scroll it with `Shift+Up` and `Shift+Down` or the mouse wheel.
- **Answer in your own words:** choose `Type your own answer…`. With several answers, your text is added to the marked options. A question without options opens the text input at once.
- **Cancel:** press `Esc` or `Ctrl+C` in the list, or `Ctrl+C` in the text input. An empty text cancels too. The agent stops and waits for your next message. It does not run the tools that it had planned after the question.

After your answer the agent goes on, without another message from you. Question and answer stay in the terminal. The question waits as long as you need: `tool_timeout_secs` does not apply to it.

The tool [`followup`](../tools.md#followup) is different: it ends the turn after the answer, and the built-in agents do not have it.

## When a question helps

The agent is told to ask only if the answer changes its work and it cannot find the answer itself. You can ask for more or fewer questions in your prompt:

- `Add a cache to the API client. Ask me before you choose where it is stored.`
- `Plan the migration to the new schema. Ask me about every decision that is hard to undo.`
- `Fix the failing tests. Do not ask, choose the smallest change.`

## Limits

- The agent asks one question at a time.
- Only the agent of the main conversation can ask, not the [subagents](../tools.md#task) and [forks](forks.md) that it starts.
- Nobody can answer if you run `wissetty` in a terminal with redirected input or output, or if the chat runs in an [editor](acp.md) that does not support forms. The agent is told so and continues with an assumption.
- Subagents that the agent starts together with a question run even if you cancel the question.
- A question is no permission check. For that, use [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules).
- Questions were tried with scripted answers of a model, not yet with real models. How often a model asks, and how well, is not known.

## Background

[Issue #285](https://github.com/aigentist/wissetty/issues/285) and [decision record 0026](../decisions/0026-2026-12-30-questions-during-the-work.md).
