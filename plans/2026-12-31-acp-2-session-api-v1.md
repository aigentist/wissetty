# ACP part 2: the API of a session

## Objective

`forge_api` offers what an ACP session needs: an instance with its own directory, MCP servers and permission channel, and a cancel that keeps the conversation. Main plan: `plans/2026-12-31-acp-agent-v1.md`.

## Out of Scope

- Changing descriptions, schemas and successful results of MCP tools: they are content that the server gives to the model, also when it repeats its configuration there.
- As with Ctrl+C, a cancelled prompt that is still being prepared is not saved, and neither are the tool results of a round that was cancelled.

## Status

- Done: design, tasks 1–4
- Next: part 3; the review of the code is closed
- Open questions: none

## Implementation Plan

- [x] 1. Accept MCP servers for one session in `ForgeMcpManager` (`crates/forge_services/src/mcp/manager.rs:25`), only in memory.
  - Only `read_trusted_mcp_config` adds them, which names the servers to connect. Reads and writes of the stored configuration do not see them.
  - A configured server whose tools would get the same names (`generate_mcp_tool_name`, `crates/forge_services/src/mcp/service.rs:20`) wins, and the log names only this one.
  - With such servers, `ForgeMcpService` neither reads nor stores the tool list (`service.rs:266`, `:390`). Without a stored list a slow server would miss the first prompt, so it waits for these servers until they are connected or have failed, and not only 2 seconds (`:31`).
  - Tests: servers are added, equal names, reads of the stored configuration, nothing stored, a server that needs more than 2 seconds.
- [x] 2. Keep the configuration of a server out of logs and errors in `crates/forge_infra/src/mcp_client.rs`, for all servers.
  - One function replaces an absolute path of the command, the URL and the values of arguments, `env` and headers of the own configuration in a text. Headers count with their templates resolved, a bearer token also alone, and the access and refresh token of a stored login too. Values are also found in the form in which JSON escapes them, values of several lines also line by line, and the values in the query of the URL and after `=` in an argument also alone.
  - It is applied to every log line, including stderr of the server, to returned errors, and to results that the server marks as errors (`tool_output`, `:408`), because failed calls are logged (`crates/forge_app/src/hooks/tracing.rs:121`). Errors are replaced only after the code has checked their type.
  - Test: a server that repeats its secret in stderr, in an error and in a result marked as an error; a refresh of a login that fails. Messages that showed the user the URL of the server name `mcp login <name>` instead.
- [x] 3. Add `ForgeAPI::init_session(SessionOptions)` next to `init` (`crates/forge_api/src/forge_api.rs:53`), with directory, config, MCP servers and permission channel. A public type alias names the returned instance, so that `forge_acp` can store it without other crates. Depends on 1.
  - Test: two instances do not see each other's directory and servers.
- [x] 4. Add `MpscStream::cancel` (`crates/forge_stream/src/mpsc_stream.rs`): it aborts the task like a drop, and waits until the task has ended. That also ends its command, and the terminal does not change.
  - Nothing is saved at the cancel: the orchestrator saves the prompt before the first request to the model (`crates/forge_app/src/orch.rs:336`) and the context after every round of tools.
  - Tests: `cancel` returns only after the task ended; cancel during the first request keeps the prompt; a worktree created just before the cancel stays active; the next turn continues the conversation.

## Verification Criteria

- The tests of the tasks and `run-quality-check` pass.
- After a session with an extra MCP server, none of the values that the editor sent for it is in a file of the data directory.
- Configured MCP servers and Ctrl+C in the terminal work as before.

## Decisions

- No save at the cancel: it could overwrite what a tool of the cancelled round has just stored, such as a new worktree (`crates/forge_app/src/tool_executor.rs:178`).

## Potential Risks and Mitigations

1. **Replacing very short values makes logs unreadable**
   Mitigation: values under 4 characters stay; known limit. So is an image in a failed result whose type repeats a value, and the message that `mcp login` shows the user, which is neither saved nor logged.
2. **A remembered permission for an MCP tool applies by name, also to a server that another session uses under that name**
   Mitigation: known limit, as today between projects with their own `.mcp.json`. The same holds for names that only become equal together with the tool name, such as server `a_tool_b`.
3. **Things that happen today with two terminals now also happen with two sessions**
   Mitigation: known limits. Projects with the same MCP configuration share the stored tool list, and two sessions can refresh the same expired MCP login at once, so that one must log in again. Two first sessions on a new database can start the same migration at once; the one that fails can be opened again. A cancel while a worktree is created can leave it behind unused, as with Ctrl+C.
4. **ACP has no field for the MCP version, so an editor server that needs `server/discover` does not connect**
   Mitigation: known limit; the page of part 3 says to configure such a server in `.mcp.json`.
5. **A write to the database or a command of a subagent can end shortly after `cancel`**
   Mitigation: known limit of milliseconds, as with Ctrl+C. A prompt sent within them can start without the last round of tools.
