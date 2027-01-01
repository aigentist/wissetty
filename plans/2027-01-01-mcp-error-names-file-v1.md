# Errors in .mcp.json name the file

## Objective

Issue #397: when the user's or the project's `.mcp.json` cannot be read or is not valid, every command that stops because of it says which file it is. Today most commands, also `wissetty -p`, show only the message of the JSON parser. The text is the one that `wissetty select mcp` already shows: `An error occurred while reading config at: <path>`, with the parser error as its cause. The exit code stays 1.

## Out of Scope

- Going on without the broken file. The command still stops, as today.
- `set_user_mcp_server_disable` (`crates/forge_services/src/mcp/manager.rs:221`) parses the text itself. `:mcp-toggle` reads the same file through `read_mcp_config` first, so a broken file is reported there. Only a file that breaks between both reads gives an error without the path.
- The hint of `mcp remove` about the other scope, which is left out on purpose when that file cannot be read (`crates/forge_main/src/ui.rs:1236`).
- JSON given to `mcp import`, which is not a file and has its own message.

## Status

- Done: tasks 1 to 5; not tried by hand in the interactive mode, on macOS and on Windows
- Next: remove this plan and open the pull request
- Open questions: none

## Implementation Plan

- [x] 1. In `crates/forge_services/src/mcp/manager.rs`, add the context with the path in `read_config` (line 64), for reading and for parsing, and remove the same context from the merging branch of `read_mcp_config` (line 192), so that the path is not shown twice. The branch for one scope (line 175) and `read_trusted_mcp_config` (lines 239 and 247) then get it without a change.
- [x] 2. In the tests of the same file, add one test with a broken user file and one with a broken project file. Each compares the complete error chain of `read_mcp_config` without a scope, `read_mcp_config` with the scope of the file, and `read_trusted_mcp_config`. Both must fail without task 1.
- [x] 3. Run the steps of the issue with a debug build and a temporary data directory: an empty file and one with an additional comma, as project file and as user file, with `mcp list`, `mcp show docs`, `mcp remove docs` (`--scope user` for the user file), `list tools` with an agent and `-p hello`. The data directory has a provider with a false key behind a closed proxy, so nothing leaves the machine.
- [x] 4. In `docs/troubleshooting.md`, add the message to the list for MCP (line 66 and below): the named file is not valid, correct its JSON.
- [x] 5. Run all checks with the script of the skill `run-quality-check`.

## Verification Criteria

- Every command of task 3 prints its path once, followed by the parser error, and exits with 1.
- A valid file, a missing file and a rejected project file behave as before; the existing tests of `manager.rs` pass unchanged.

## Decisions

- The path is added where the file is read, not in each caller, so a new caller cannot forget it.
- The message is described in `docs/troubleshooting.md` and not in `docs/mcp.md`, because the other error messages of MCP are there and each topic has one page.

## Potential Risks and Mitigations

1. **Code that compares the text of the old error**
   Mitigation: a search for the text of the message finds only `manager.rs`; the complete checks run at the end.
