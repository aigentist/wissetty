# Count the time limit of a command from its start

## Objective

Issue #412: without the experiment `agent_view` only one shell command runs at a time, and the wait for the others counts towards `tool_timeout_secs`. A valid command of a parallel subagent is stopped although it needs less time than the limit. After this change the limit of a `shell` call counts from the moment its command may start.

## Out of Scope

- Running commands of subagents in parallel without `agent_view` (#418)
- Programs that go on after the time limit (#287)
- A limit for the wait itself. A command of the user with `!` has no limit, so commands behind it wait until it ends or the user presses Ctrl+C.
- A sign in the terminal that a command is waiting. Its title is printed before the wait, as today.

## Status

- Done: cause checked in the code of `main` (6414718a); a candidate exists as commit 968219c5 on the local branch `fix/412-queued-command-timeout`
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Take over the candidate 968219c5 on current `main` and check every part of it against the tasks below.
- [ ] 2. Let the executor report the start. `execute_command_internal` (`crates/forge_infra/src/executor.rs:128`) waits for its lock and then for `TerminalUser::enter`. After both it sends on an optional `oneshot` sender, a new last argument of `CommandInfra::execute_command` and `ShellService::execute`. All other callers pass nothing.
  - Test in the same file: a second command has not reported its start while the first one runs, and does so afterwards.
- [ ] 3. Start the clock at that signal. `call_with_timeout` (`crates/forge_app/src/tool_registry.rs:132`) gets a future that ends when the limit begins to count. Only a `shell` call without a detached thread waits for the signal. For all other tools, MCP and detached commands the limit counts at once, as today. The error text stays the same.
  - Tests with paused time: a wait longer than the limit does not stop a short command; a command that itself runs too long is stopped, with and without a wait; a detached command is limited at once.
- [ ] 4. Describe the behaviour in `docs/tools.md` (section of `shell`) and in the row `tool_timeout_secs` of `docs/configuration.md`.
- [ ] 5. Run all quality checks and repeat the trial of the issue with a local fake model server, on `main` and on the branch. Then remove this plan and open the pull request.

## Verification Criteria

- Limit of 6 seconds, two subagents of one `task` call, each with `sleep 4`: on `main` the second one fails with `timed out after 6 seconds`, on the branch both return `finished`.
- Limit of 3 seconds, the same commands: both fail with `timed out after 3 seconds`.
- With `agent_view` on, both commands still run at the same time and keep their limit.
- Ctrl+C while one command runs and another waits ends the turn, and the waiting command never starts.
- `quality_check.py` reports success.

## Decisions

- The registry keeps the only time limit. When it is over, the call is dropped as today, so the cleanup of the processes does not change.
- If a call ends or fails before the signal, the sender is dropped, which also starts the clock. A forgotten signal therefore cannot remove the limit.

## Potential Risks and Mitigations

1. **The extra argument touches many callers and mocks**
   Mitigation: they only pass `None`; the compiler finds every one.

## Alternative Approaches

1. Time limit inside the executor: a second place for limits, and the work after the command would have none.
2. Lock taken in the registry: git calls and `!` commands use the same lock, so it would have to be handed through the layers.
3. Task-local signal: fewer changed lines, but a hidden dependency between layers.
