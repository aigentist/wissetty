# Agents, models and saved conversations in ACP editors

## Objective

Issue #353: in an editor that uses `wissetty acp`, the user chooses the agent, the model and the reasoning level for one chat, and lists and opens saved conversations of a project, also those started in a terminal. Conversations from the editor continue in a terminal as today.

## Out of Scope

- Forking, renaming and deleting conversations from the editor
- The older `modes` of the protocol
- Restoring the agent and model that a loaded conversation used last: defaults apply
- Messages replaced by a summary before this change
- Reasoning that a compaction copied (`crates/forge_app/src/compact.rs:244`) can be shown twice
- Old conversations without a stored directory: only the list with `cwd` has them
- A save still running when a turn is cancelled can miss in a history loaded then
- Two programs in the same conversation at once: the last save wins, as today
- Piped input is hidden like other attached context
- A provider with an expired login and no saved list shows only the models of the agents until it is used
- Importing an older dump of a conversation (`--conversation`) keeps its later archive

## Status

- Done: analysis, five reviews, tasks 1-4
- Next: task 5
- Open questions: none. The pull request waits for the release of 1.3.0.

## Implementation Plan

- [x] 1. Store the messages that a compaction replaces
  - Why: compaction overwrites them (`crates/forge_app/src/hooks/compaction.rs`, `crates/forge_app/src/app.rs:373`)
  - New table `conversation_history` (row number, conversation ID, messages as JSON) with a migration in `crates/forge_repo/src/database/migrations`
  - `ConversationRepository` (`crates/forge_domain/src/repo.rs:42`) and `ConversationService` (`crates/forge_app/src/services.rs:291`) get two methods: save a compacted conversation with its replaced messages in one transaction, and read the replaced messages in order
  - `delete_conversation` removes the rows in the same transaction, only if the conversation belongs to the workspace
  - Tests in `conversation_repo.rs`: order of two compactions, deletion, deletion from a foreign workspace keeps the rows
- [x] 2. Use it in both compactions (depends on 1)
  - The compactor also returns the messages it cuts (`crates/forge_app/src/compact.rs:150`), including a previous summary. Droppable ones are not archived
  - `CompactionHandler` gets the services; the hook and `compact_conversation` save through the new method, and the hook changes the running conversation only after that save, because the error path saves it again (`crates/forge_app/src/app.rs:312`)
  - Tests: first and second compaction, nothing replaced, the hook and the manual compaction store the messages, a failed save leaves the conversation unchanged
- [x] 3. Override model and effort in one application instance
  - `ForgeAgentRegistryService` (`crates/forge_services/src/agent_registry.rs:13`) keeps an optional provider with model and an optional effort and applies them in `get_agent` and `get_agents`
  - They apply to the active agent, and to other agents only where these use the configured default, so a subagent with its own model keeps it. Naming exactly the default counts as using it (known limit)
  - A chosen level other than `none` also enables reasoning, because `enabled = false` would win (`crates/forge_domain/src/context.rs:694`)
  - Tests: active agent, subagent with and without own values, reload keeps the override, removing the effort
- [x] 4. Offer the choices in the editor (depends on 3)
  - New module `crates/forge_acp/src/options.rs` builds three selections: agent, model grouped by provider, reasoning level with "default"
  - Answers to `session/new` and `session/load` contain them; `session/set_config_option` changes one and returns all. Unknown values are an invalid parameter
  - The model list comes from a new method that uses saved lists, waits at most 10 seconds and refreshes no login: parallel or stopped refreshes could lose a new token (`crates/forge_repo/src/provider/provider_repo.rs:636`). The models of the agents are always offered. A value names provider and model. The list stays in the session
  - A change is only noted in the session. A prompt takes the noted values when its turn is reserved (`begin`) and applies them before it starts, so an accepted turn and its subagents keep theirs
  - Tests: unit tests for the options; in `crates/forge_main/tests/acp.rs` the provider gets the chosen model and effort, a second session does not, a change during a turn waits for the next prompt, and the configuration file is unchanged
- [ ] 5. List conversations (`session/list`, advertised in `initialize_response`, `crates/forge_acp/src/server.rs:126`)
  - Move `user_initiated_conversations` (`crates/forge_main/src/ui.rs:3113`) to `forge_domain` and use it in both places
  - With `cwd`: the conversations of that directory. Without it, as the import of Zed asks: those of all directories in the table `workspaces` that still exist, through one new repository method
  - One page, at most `max_conversations`, newest first, with title and time. An unreadable record is skipped in the list of all directories
  - Tests: repository test for the directories; integration test with a conversation started by `wissetty -p`
- [ ] 6. Load a conversation (`session/load`, advertised as `loadSession`) (depends on 1, 4)
  - `Session::new` (`crates/forge_acp/src/session.rs:33`) takes the conversation ID. An unknown ID is "session not found"
  - If the session is open, it is closed first, which cancels its turn
  - New module `crates/forge_acp/src/replay.rs` turns the history into updates, all sent before the answer: messages before the summary, the archived ones, the rest. It shows what the user typed (`raw_content`), images, answers, reasoning, and tool calls with result and status. Other messages stay hidden
  - Where a summary has nothing archived, also if it is the oldest archived entry, a note says so
  - Tests: unit tests for the order, hidden messages and the note; integration tests: history after a compaction, the next prompt contains the history, a conversation from the editor continues in the terminal
- [ ] 7. Documentation (depends on 1-6)
  - `docs/experimental/acp.md`: how it works, limits, background; `docs/security-and-privacy.md`: replaced messages are kept until the conversation is deleted
  - Decision record in `docs/decisions/` for the archive and the override
- [ ] 8. Run all checks, try the real binary with a temporary data directory, move what is left of this plan and remove it before the merge

## Verification Criteria

- A change of agent, model or reasoning level reaches the provider only from that session
- A conversation from the terminal is listed and loaded with all messages, also after two compactions
- `wissetty --conversation-id` continues a conversation from the editor

## Decisions

- Separate table instead of a field in the context: each save and each list reads and writes the whole context, which would grow without limit
- One transaction for conversation and archive: a turn cancelled between two saves would lose messages or store them twice
- The list has the limit `max_conversations` like the terminal
- All reasoning levels are offered for each model, as in the terminal
- Loading does not compare the directory with that of the conversation: the terminal allows it too

## Potential Risks and Mitigations

1. **The database grows**
   Mitigation: each message is stored once, deletion removes it
2. **A slow provider delays a new chat**
   Mitigation: saved lists and a time limit; the models of the others are offered
3. **A copy of a compacted conversation has no archive**
   Mitigation: the note is shown

## Alternative Approaches

1. Send the model list later as an update: no waiting, but Zed (read in its source) applies the user's default model directly after the start, when it would be missing
