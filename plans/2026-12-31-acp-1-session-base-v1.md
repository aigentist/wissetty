# ACP part 1: a session without the terminal

## Objective

The services can work for a session that has its own directory and gets its permission answers through a channel. This is the base for ACP (`plans/2026-12-31-acp-agent-v1.md`). The terminal behaves as before, except for the directory of MCP servers and of a search without a path with `-C` or `--sandbox` (task 1).

## Out of Scope

- Everything that knows ACP (part 3) and MCP servers sent by an editor (part 2).
- Rules lost when two processes write `permissions.yaml` at the same time, as today.

## Status

- Done: design, tasks 1–4
- Next: review of the code, then part 2
- Open questions: none

## Implementation Plan

- [x] 1. Use the directory of the session instead of that of the process.
  - A search without a path, or with an empty one, gets the `cwd` of the environment in `crates/forge_app/src/tool_executor.rs:342`, where given paths are already resolved. The service then no longer needs `current_dir()` (`crates/forge_services/src/tool_services/fs_search.rs:34`).
  - `create_connection` (`crates/forge_infra/src/mcp_client.rs:177`) starts stdio servers in the `cwd` of its environment. In the terminal both change only `-C` and `--sandbox`: a search and a server then use the project whose `.mcp.json` is read. `docs/mcp.md` and `docs/tools.md:88` say so.
  - Tests: a search without a path; a server that reads a relative file.
- [x] 2. Keep parallel sessions from losing permission rules. One process-wide lock in `crates/forge_services/src/policy.rs` covers every read of the file, the change in `modify_policy` (`:209`) and the first creation in `init_policies` (`:229`), so nobody reads a half-written file. The read inside `modify_policy` does not take the lock again.
  - A change and the creation run in a task of their own that holds the lock, because a cancelled turn must not release it during the write.
  - Test: two services remember different rules at the same time, starting without a file; both rules are in it.
- [x] 3. Add `confirm_permission(PermissionQuestion)` to `UserInfra`, next to `select_one_enum` (`crates/forge_app/src/infra.rs:268`). It returns an optional `PolicyPermission` and by default asks with `select_one_enum`, so the terminal does not change.
  - `PolicyPermission` moves from `policy.rs:22` to `forge_domain`. `PermissionQuestion` holds the message and the operation as it will run, because the message cuts a command after 60 characters (`policy.rs:36`).
  - `ForgeRepo` forwards the method like its neighbour (`crates/forge_repo/src/forge_repo.rs:439`).
  - Tests: every answer and none; a long command and one changed by a hook are complete.
- [x] 4. Give `ForgeInfra` (`crates/forge_infra/src/forge_infra.rs:38`) an enum `Interaction`: `Terminal`, or `Client` with a channel for permission requests, each with a oneshot for its answer. Depends on 3.
  - `Client`: `confirm_permission` uses the channel; a closed channel or a dropped oneshot is no answer, which the policy already treats as a rejection. `can_prompt` is false and all other questions get no answer.
  - `Client`: `execute_command` runs through `execute_command_detached`, which has no stdin and prints nothing. The receiver of its live output is closed at once, so a noisy command never waits for it. Today the command prints (`crates/forge_infra/src/executor.rs:157`) and inherits stdin.
  - Tests: answer, dropped answer, closed channel; a command that reads stdin ends; a command with more output than the channel holds, but less than the limit of 10 MiB (`executor.rs:25`), ends and its result is complete.

## Verification Criteria

- The tests of the tasks and `run-quality-check` pass.
- Permission questions in the terminal look and work as before.
- In `Client` mode nothing that runs during a turn reads stdin or writes to stdout.

## Potential Risks and Mitigations

1. **Trust in `.mcp.json` and project hooks is asked only in the terminal**
   Mitigation: scope of #352. In `Client` mode the question gets no answer, so without an earlier one from the terminal these do not run. The page of part 3 says so.
2. **`.env` files are read once, from the directory of the process**
   Mitigation: known limit on the page of part 3.
