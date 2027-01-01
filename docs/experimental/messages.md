# Messages while the agent works

You can write to the agent while it works, for example to correct it, without stopping it. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn messages on or off

For one start:

```bash
WISSETTY_MESSAGE_WHILE_WORKING=true wissetty
```

In [ZSH](../zsh.md) and [Bash](../bash.md), for all `:` prompts of the current shell:

```bash
export WISSETTY_MESSAGE_WHILE_WORKING=true
```

Permanently, choose **Messages while the agent works** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
message_while_working = true
```

## How it works

| Mode | Open the input while the agent works |
| --- | --- |
| Interactive | Start to type |
| `:` prompt in the shell, `wissetty -p` | Type `:`, then the message |

The line with the waiting animation shows the key in bold while you can use it:

```text
⠹ Researching 1:12m · ":" to write a message · Ctrl+C to interrupt
```

Messages that wait are shown below it:

```text
⠹ Researching 1:12m · ":" to write a message · Ctrl+C to interrupt
  Waiting (tab to edit): use tabs, not spaces
  Waiting: skip the docs
```

In a `:` prompt the colon only opens the input and is not part of the text, so `:model` becomes the message `model`. The input covers the output of the agent, which is back when the input closes:

```text
The agent waits while this input is open. Enter sends the message, Ctrl+C closes the input.
? Message to the agent: use tabs, not spaces
```

- **Send:** press `Enter`. `Queued` shows that Wissetty has the message, `Delivered` that it is part of the conversation. The agent gets it with its next request to the model, after the tool calls that already run. You can send several messages.
- **See what waits:** the lines below the waiting animation show your messages until the agent has them, at most three and then the number of the others. `Sending` marks a message that is on its way, for example while a hook checks it.
- **Change or withdraw a message:** press `Tab` while it waits. With several messages, choose one first. `Enter` saves the new text in the same place, an empty text withdraws the message, and `Ctrl+C` leaves it as it was. A message with `Sending` cannot be changed any more.
- **Take your time:** while the input is open, the agent starts no further command and does not finish. The answer that arrives in the meantime is shown afterwards. There is no time limit.
- **Close the input:** press `Ctrl+C`, or `Enter` without a text. The agent continues.
- **Stop the agent:** press `Ctrl+C` while no input is open, as always.
- **Message during the last answer:** the agent does not finish but continues with your message.
- **Message that was not delivered:** if the work ends before that, for example because of an error or `Ctrl+C`, `Not delivered` shows the text, so that you can copy it. Your shell never runs it as a command.

Commands such as `:model`, `/compact` or `!ls` do not run while the agent works. The input stays open and says so. To send such a text as a message, put `: ` in front of it, for example `: /tmp is full`. When you change a waiting message, its text is taken as it is, without these rules. With this setting, `: ` also works at the normal prompt of the interactive mode.

A command that the agent runs keeps the keyboard. What you type then goes to the command, for example to a question of `sudo`, and no input opens until it ends. To write also during commands, turn on [messages during commands](messages-during-commands.md).

## Limits

- The lines with waiting messages are hidden while an answer is printed and while a command has the keyboard. They are back afterwards.
- It works on Linux. On macOS nobody has tried it yet. On Windows the setting has no effect.
- It needs a terminal. With redirected input or output no input opens.
- A message waits until running subagents are done, and until a failed request has been repeated.
- A tool call that is already being prepared, such as one of an MCP server, does not wait for the open input.
- Other keys that you press while no input is open are dropped. Text that you type while a command runs is visible to that command.
- A [hook](../customization.md#run-your-own-commands-with-hooks) that reads from the terminal itself can take keys from the input.
- When the agent hands over to you with a question at the end of its work, messages that were not delivered are shown again and not sent.
- After the question whether to continue at a limit, a text that you type into that question is not kept as a message.
- The confirmation of a message can break the formatting of an answer that is being shown.
- It was tried with scripted answers of a model, not yet with real models.

## Background

[Issue #299](https://github.com/aigentist/wissetty/issues/299), [issue #441](https://github.com/aigentist/wissetty/issues/441).
