# Agent view

You see each subagent in its own row while it works, and you can open it and watch what it does. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn the agent view on or off

For one start:

```bash
WISSETTY_AGENT_VIEW=true wissetty
```

In [ZSH](../zsh.md) and [Bash](../bash.md), for all `:` prompts of the current shell:

```bash
export WISSETTY_AGENT_VIEW=true
```

Permanently, choose **Agent view** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
agent_view = true
```

## How it works

Without the agent view, everything that subagents do is printed between the output of the main agent. With it, the main output shows one line when a subagent starts, and otherwise only what the main agent does: its reasoning, its tool calls and its answers.

Each subagent, also a [fork](forks.md), has a row below the status line with its name, its task, its time and the size of its context. The sign at the start of the row shows the state: `●` works, `✓` is done and `✗` has failed. The row stays until the main agent has finished, so you can also open a subagent that is already done.

A subagent that was started by another subagent is shown below it, as a tree. The keys go through the rows in the same order:

```text
  ● SAGE · Compare the two parsers · 42s · ctx 31.0k/200.0k
  ├─ ✓ SAGE · Read the old parser · 12s · ctx 18.2k/200.0k
  └─ ● SAGE · Read the new parser · 09s · ctx 9.4k/200.0k
  ● WISSETTY · Fix the tests · 20s · ctx 22.7k/200.0k
```

At most five rows are shown: those around the selected subagent, or around the newest one, with the number of the others.

| Key | In the rows | In an open view |
| --- | --- | --- |
| `↑`, `↓` | Select a row; `↓` starts at the first subagent, `↑` at the last | Scroll |
| `Page Up`, `Page Down` | | Scroll by a page |
| `Enter` | Open the selected subagent | |
| `←`, `→` | | Go to the previous or next thread, including the main agent |
| `Esc` | Remove the selection | Go back to the main agent, without a selection |

The view shows the prompt of the subagent, its reasoning, its answers, its tool calls and the output of its commands. It follows the newest output until you scroll up. The subagent and the main agent continue while you watch.

The view closes by itself when Wissetty needs the screen: when the main agent runs a shell command that has the terminal, when a question waits for you, after an error and at the end of the work. Everything else that the main agent does meanwhile appears when you go back.

`Ctrl+C` stops the work, as always, including the commands of the subagents.

## Commands of subagents have no terminal

While the agent view is on, a shell command of a subagent cannot ask you anything. `sudo` or `ssh` with a password prompt fails in a subagent instead of waiting. Commands of the main agent keep the terminal as before, unless [messages during commands](messages-during-commands.md) are on, so let the main agent run a command that needs your password.

Commands of different subagents run at the same time instead of one after another.

## Limits

- It works on Linux. On macOS nobody has tried it yet. On Windows the setting has no effect.
- It needs a terminal. With redirected input or output, everything is printed as without the setting.
- From the start of the first subagent until the end of the work, text that you type is lost, also text typed just before that start, unless it is one of the keys above or a [message to the agent](messages.md).
- You cannot write to a subagent or stop a single one.
- You cannot open a subagent after the work has ended. Its conversation is saved as before.
- Paths in the view are not [links](../usage.md#open-a-file-from-the-output).
- Of the output of one command, the view keeps the first and the last 512 KiB. The agent gets the output that it would get without this limit.
- Commands that use the same lock, such as two `cargo` commands in one project, still wait for each other, and subagents can change the same files.
- If Wissetty is ended with `SIGKILL`, commands of subagents keep running.
- It was tried with scripted answers of a model, not yet with real models.

## Background

[Issue #236](https://github.com/aigentist/wissetty/issues/236).
