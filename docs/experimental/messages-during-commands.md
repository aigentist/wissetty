# Messages during commands

You can write to the agent also while one of its shell commands runs, for example a long build, and see the messages that wait. This is an [experimental feature](README.md): it is off by default and can change or be removed.

It extends [messages while the agent works](messages.md) and has no effect without that experiment.

## Turn it on or off

For one start:

```bash
WISSETTY_MESSAGE_WHILE_WORKING=true WISSETTY_MESSAGE_DURING_COMMAND=true wissetty
```

Permanently, turn on **Messages while the agent works** and **Messages during commands** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set both in the configuration file:

```toml
message_while_working = true
message_during_command = true
```

## How it works

The line with the waiting animation stays below the output of the command, with the same keys as during the rest of the work:

```text
● [12:26:30] Execute [/usr/bin/zsh] cargo build
   Compiling serde v1.0.228
   Compiling tokio v1.48.0
⠹ Researching 1:12m · ":" to write a message · Ctrl+C to interrupt
  Waiting (tab to edit): use tabs, not spaces
  Building [=====>      ] 120/310
```

- **Write, change or withdraw a message:** as described in [messages while the agent works](messages.md#how-it-works). The command does not get what you type.
- **Delivery:** a message does not interrupt the command. The agent gets it together with the result of the command.
- **Output:** finished lines appear above the animation with their colours. A line that is not finished, such as a progress bar, is shown below it until it ends.
- **Stop:** `Ctrl+C` stops the work and ends the command with the programs that it started. The [time limit of commands](../configuration.md) does the same.

## Commands have no terminal

While this experiment is on, a shell command of the agent cannot ask you anything:

- `sudo` and `ssh` with a password prompt fail instead of waiting. Run such a command yourself, or turn the experiment off.
- Editors, pagers and other programs that need the terminal fail or end at once. A program that reads its input gets an empty one.

Commands of subagents do not change: they keep the terminal, unless the [agent view](agent-view.md) is on. While such a command has the terminal, no input opens. Commands that you run yourself with `!` also keep it.

## Limits

- While the input for a message is open, the output of the command is held back. It appears when you close the input.
- Programs that move the cursor up to draw several lines again show their lines one below the other.
- If Wissetty is ended with `SIGKILL`, the command keeps running.
- It works on Linux. On macOS nobody has tried it yet. On Windows the setting has no effect.
- It was tried with scripted answers of a model, not yet with real models.

## Background

[Issue #442](https://github.com/aigentist/wissetty/issues/442), [decision 0044](../decisions/0044-2027-01-01-messages-during-commands.md).
