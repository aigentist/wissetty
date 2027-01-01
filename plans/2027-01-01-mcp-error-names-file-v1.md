# Errors in .mcp.json name the file

## Objective

Issue #397: when the user's or the project's `.mcp.json` cannot be read or is not valid, every command that reads it says which file it is. Today most commands, also `wissetty -p`, show only the message of the JSON parser. The text is the one that `wissetty select mcp` already shows: `An error occurred while reading config at: <path>`, with the parser error as its cause. The exit code stays 1.

## Out of Scope

- Going on without the broken file. The command still stops, as today.
- `set_user_mcp_server_disable` (`crates/forge_services/src/mcp/manager.rs:221`) parses the text itself. `:mcp-toggle` reads the same file through `read_mcp_config` first, so a broken file is reported there. Only a file that breaks between both reads gives an error without the path.
- JSON given to `mcp import`, which is not a file and has its own message.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. In `crates/forge_services/src/mcp/manager.rs`, add the context with the path in `read_config` (line 64), for reading and for parsing, and remove the same context from the merging branch of `read_mcp_config` (line 192), so that the path is not shown twice. The branch for one scope (line 175) and `read_trusted_mcp_config` (lines 239 and 247) then get it without a change.
- [ ] 2. In the tests of the same file, add one test with a broken user file and one with a broken project file. Each compares the complete error chain of `read_mcp_config` without a scope, `read_mcp_config` with the scope of the file, and `read_trusted_mcp_config`. Both must fail without task 1.
- [ ] 3. Run the steps of the issue with a debug build and a temporary data directory: an empty file and one with an additional comma, as project file and as user file, with `mcp list`, `mcp show`, `mcp remove`, `list tools` and `-p`.
- [ ] 4. Run all checks with the script of the skill `run-quality-check`.

## Verification Criteria

- Every command of task 3 that reads the broken file prints its path once, followed by the parser error, and exits with 1.
- A valid file, a missing file and a rejected project file behave as before; the existing tests of `manager.rs` pass unchanged.

## Decisions

- The path is added where the file is read, not in each caller, so a new caller cannot forget it.
- The pages in `docs/` stay unchanged, because none describes this message. The release note goes into the description of the pull request, because the notes of 1.3.0 are written right before the release.

## Potential Risks and Mitigations

1. **Code that compares the text of the old error**
   Mitigation: a search for the text of the message finds only `manager.rs`; the complete checks run at the end.
