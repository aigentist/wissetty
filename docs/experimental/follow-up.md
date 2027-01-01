# Follow-up prompts

With `:.` instead of `:` in your shell, Wissetty does not end after the answer. You write the next prompt at once, or press `Esc` to end. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn follow-up prompts on or off

For all `:.` prompts of the current shell, in [ZSH](../zsh.md) and [Bash](../bash.md):

```bash
export WISSETTY_FOLLOW_UP=true
```

In [PowerShell](../powershell.md):

```powershell
$env:WISSETTY_FOLLOW_UP = "true"
```

Permanently, choose **Follow-up prompts** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
follow_up = true
```

While it is off, `:. <text>` works like `: <text>`, and a note tells you how to turn it on.

## How it works

Type a colon, a dot, a space and your prompt:

```text
:. Find out why the login test fails
```

Below the answer a line for the next prompt opens:

```text
: next prompt | ESC - end
```

| Key | In the empty line | With text in the line |
| --- | --- | --- |
| Enter | Nothing | Sends the prompt |
| Esc | Ends Wissetty and returns to the shell | Deletes the text |
| Ctrl+C | Nothing | Deletes the text |
| Ctrl+D | Nothing | Nothing |

- **Same conversation:** every prompt continues the conversation of the first one, with the same agent and model. After `Esc` you can also continue it with `:` or `:.`.
- **Subagents:** they keep their context. The agent can give a follow-up question to the subagent that did the work, and that one to its own subagents. The agent decides whether it does this; to be sure, ask for it: `Ask the same agent which files it checked`.
- **Interrupt:** `Ctrl+C` while the agent works stops the work and opens the line. An error opens it too.
- **Keys during the work:** what you type before the line opens is dropped. To write to the agent while it works, turn on [messages while the agent works](messages.md).
- **Commands:** `:model`, `/compact` or `!ls` do not run in this line. Press `Esc` first. To send such a text as a prompt, put `: ` in front of it.

`wissetty -p "<text>" --follow-up` does the same without the shell plugin. Without a terminal, for example with redirected output, it ends after the answer.

## Cost and speed

A follow-up request starts with the same content as the one before, so a provider with a prompt cache can use it again. The prompt is then cheaper and answered faster. This is not possible when:

- the cache has expired. Providers keep it only for a limited time after the last request.
- the model, the tools, the rules or the skills have changed
- the conversation was [compacted](../configuration.md#compact-shorten-long-conversations)
- `WISSETTY_TERM_OUTPUT=tmux` is set. The output of the terminal is sent only with the first prompt and removed before the second one.

## Limits

- The shell is busy until you press `Esc`.
- The prompts that you write in this line are in the history of Wissetty, not in that of your shell.
- [Forks](forks.md) are off in a `:.` prompt, also if you turned them on.
- Only the first prompt gets piped text and the [commands that you ran before](../zsh.md#terminal-context).
- Alt+V for [images from the clipboard](paste-image.md) does not work in this line. It works in the first prompt.
- There is no `:.` for a certain agent. Choose the agent first, for example with `:sage`, then use `:.`.
- A subagent that was interrupted or failed cannot be continued.
- It was tried by hand with a real model. How much the prompt cache saves was not measured.

## Background

[Issue #445](https://github.com/aigentist/wissetty/issues/445) and the [decision](../decisions/0048-2027-01-01-follow-up-prompts.md).
