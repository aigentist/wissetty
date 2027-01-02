# The time limit ends a command with its descendants

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#287](https://github.com/aigentist/wissetty/issues/287), [#519](https://github.com/aigentist/wissetty/pull/519)

## Decision

When a shell command in the terminal reaches `tool_timeout_secs`, Wissetty ends it with all its descendants. It finds them through their parents: it stops the command with SIGSTOP, stops the children of stopped processes until it finds no new one, and then kills all of them with SIGKILL. On Windows, `taskkill /T` does this.

- The command stays in the process group and session of Wissetty, as [0018](0018-2026-12-28-commands-keep-the-terminal.md) says.
- Only the time limit does this. Ctrl+C reaches the programs through the terminal, as before.
- If a killed process had the terminal, Wissetty takes it back at once.

## Reasons

- The agent is told that the command timed out, so its programs must not change files afterwards.
- A killed parent leaves its children to another process, and they cannot be found any more. Stopped processes keep their children and start no new ones.
- A killed shell counts as existing until it is reaped. The check for a job that still needs the terminal would leave it the terminal, and Wissetty would stay in the background.

## Rejected

- **A process group or session for each command:** it contradicts 0018.
- **cgroups or a child subreaper:** only on Linux, and they would also find background processes that must survive a command that ended normally ([#199](https://github.com/aigentist/wissetty/issues/199)).
- **SIGTERM first:** a program could go on working after the limit, and Wissetty would have to wait for it.

## Consequences

- A process whose parent has already ended, such as a daemon, and processes of another user, such as those of `sudo`, keep running.
- The output until the limit is still missing in the result of the tool.
