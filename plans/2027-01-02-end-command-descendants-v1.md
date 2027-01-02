# End the programs of a shell command with it

## Objective

When a shell command of the agent reaches `tool_timeout_secs`, the programs that it started end too, so they cannot change files after the agent was told that the command timed out ([#287](https://github.com/aigentist/wissetty/issues/287)).

## Out of Scope

- The output up to the timeout in the tool result. The issue lists it as related; it is a change of its own.
- `!` commands of the user (`execute_command_raw`), which have no time limit.
- Ctrl+C and signals that end Wissetty itself, such as SIGTERM.
- Known limits: a process whose parent has already ended (`(program &)`, a daemon) is no longer a descendant and keeps running. Processes of another user, such as those of `sudo`, cannot be killed. A program that starts another one in the moment in which it is stopped, or that `TerminalGuard` continues just then, can lose a child to init; this needs several rare events within milliseconds. When the shell has ended normally and the limit falls into the second in which its output is still read, the pipes close and a background process that writes can end, as today.

## Status

- Done: tasks 1 to 4, `docs/tools.md` and the decision record; the steps of the issue on the built program leave no `sleep` and no file with the change, and both without it
- Next: open the pull request, then the rest of task 5: a point with its link in `docs/releases/v1.4.0.md` under "In the terminal", and the removal of this plan
- Not tried: macOS and Windows
- Open questions: none

## Implementation Plan

- [x] 1. Tell the executor that the limit is over. `started`, the channel on which a command in the terminal reports its start, carries a small handle (a shared flag) instead of `()`. `call_with_timeout` (`crates/forge_app/src/tool_registry.rs`) keeps it and sets the flag when the limit is over, before it drops the call. The type goes through `CommandInfra::execute_command` and the shell service without a new parameter, and `measure` (`crates/forge_app/src/tool_executor.rs`) passes the handle on. Detached commands and MCP calls start at once as today.
- [x] 2. Add a guard for commands in the terminal to `crates/forge_infra/src/process_tree.rs`. When it is dropped before the command has ended and the flag is set, it ends the command with all descendants; otherwise it does nothing.
  - Unix: stop the command with SIGSTOP, read the process table, stop the children of stopped processes, and repeat until no new one is found. Then kill all of them with SIGKILL. Without the stop, a killed parent would leave its children to init before they are found. Only single processes get signals, never the group of Wissetty.
  - `parent_ids` returns each process with its parent: `/proc/<pid>/stat` on Linux (the fields after the last `)`), `ps -A -o pid= -o ppid=` elsewhere.
  - Windows: the `taskkill /T` of `ProcessTreeGuard`.
  - `execute_command_internal` (`crates/forge_infra/src/executor.rs`) declares it after the child and the readers of both pipes, so that it is dropped before them, and disarms it when `wait` has the exit status. A pipe that closes first would end a writing command with SIGPIPE before its children are found. The existing guards do not change.
- [x] 3. Take the terminal back (`take_terminal_from` in `crates/forge_infra/src/terminal_guard.rs`) when the process group of a killed process has it. A killed interactive shell still counts as existing until it is reaped, and `TerminalGuard` would leave Wissetty in the background. The test failed without this. It replaces the planned repeated attempts, because it needs no waiting.
- [x] 4. Add tests in the same files:
  - after the limit, `execute_command` ends a pipeline with a subshell, and the file is not created; also for a command that writes all the time
  - a call dropped without the limit, as after Ctrl+C, leaves the descendants running
  - `call_with_timeout` sets the flag only when the limit is over
  - it ends a child in a process group of its own (`set -m`)
  - an interactive shell below the command is ended and Wissetty is the foreground job again (with `run_in_terminal`)
  - `test_background_process_can_write_after_the_command` covers #199 already and must still pass
- [ ] 5. Update `docs/tools.md` (section `shell`) and `docs/releases/v1.4.0.md` (new point, known limit removed), and add a decision record in `docs/decisions/`. Before the merge, remove this plan.

## Verification Criteria

- The steps of the issue, run against the built program with a local fake model server, leave no `sleep` and no file `survived`, and Wissetty goes on working.
- `quality_check.py` passes without failures.

## Decisions

- Only the time limit ends the descendants. Ctrl+C stays as it is, so that programs can clean up.
- SIGKILL without a SIGTERM before it.

## Potential Risks and Mitigations

1. **A process id is given to another process between reading the table and the signal**
   Mitigation: the command itself is not reaped before the guard is dropped, and the time for the others is a few milliseconds. Accepted, as in the existing loop for sessions.
2. **Dropping blocks a thread of the runtime**
   Mitigation: it reads the process table a few times, and only when a command reaches the limit.

## Alternative Approaches

1. Process group or session of its own for each command: decision 0018 keeps commands in the group and session of Wissetty.
2. cgroups or a child subreaper: only on Linux, and would also find background processes that must survive (#199).
