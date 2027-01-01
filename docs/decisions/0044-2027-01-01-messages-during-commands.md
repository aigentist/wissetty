# 0044: With an experiment, commands give up the terminal for messages

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#442](https://github.com/aigentist/wissetty/issues/442)

## Decision

With `message_during_command = true` and `message_while_working = true`, shell commands of the main agent run in their own session without a terminal, as those of subagents in the agent view ([0037](0037-2026-12-31-agent-view.md)). Wissetty prints their output above its footer and keeps reading the keys. It is an own experiment, off by default.

For this experiment only, it changes [0018](0018-2026-12-28-commands-keep-the-terminal.md), by which commands keep the terminal, and [0028](0028-2026-12-30-messages-while-working.md), by which no input opens during a command.

## Reasons

- Only one program can read the keys. A command that could ask for a password would also get parts of a message.
- The footer can only stay in place when everything that the command prints goes through Wissetty.
- The price is that `sudo`, `ssh` and editors cannot ask the user. Users who only want to write between commands must not pay it, so the setting is separate.
- The run without a terminal existed for the agent view, with its end after `Ctrl+C` and the time limit.

## Rejected

- **A pseudo terminal for each command:** it keeps password prompts possible, but needs a terminal emulator between the command and the footer, and a rule for who gets the keys.
- **Only a notice that no message is possible during a command:** it does not solve the request.
- **The same for subagents without the agent view:** their commands run at the same time and would print into each other.

## Consequences

- `ToolCallStart` says whether a call needs the terminal. The name of the tool is no longer enough for that.
- Before the setting is turned on by default, commands need a way to ask for a password.
