# Keep the start of the request stable

## Objective

The provider can use its prompt cache for the next prompt of a conversation and for a resumed subagent, also after files were added or removed. Today the system prompt lists the files again for every prompt, so a new file changes the start of the request (issue #444).

## Out of Scope

- Resuming subagents by their ID: issue #443.
- Other changes of the start of the request: tools, model, rules, skills and a compaction still invalidate the cache.
- A changed `max_extensions` applies to new conversations only.

## Status

- Done: all tasks, the decisions are in `docs/decisions/0041`
- Next: remove this plan and open the pull request
- Open questions: none

## Implementation Plan

- [x] 1. Add a type for the working directory, its file list and the statistics of the file extensions to `crates/forge_domain/src/system_context.rs`, and an optional field for it to `Context` in `crates/forge_domain/src/context.rs`.
- [x] 2. Store the field in `ContextRecord` in `crates/forge_repo/src/conversation/conversation_record.rs`. Tests: it is saved and loaded, and an older record without it loads.
- [x] 3. Use the stored value in `add_system_message` in `crates/forge_app/src/system_prompt.rs`. Read the files again only if there is none or if it belongs to another working directory. Depends on task 1. Tests in `crates/forge_app/src/app.rs`: two requests with a new file between them start with the same content, for a main agent and a subagent; another directory gives a new list.
- [x] 4. Say in `templates/wissetty-custom-agent-template.md` that the list is from the start of the conversation, so that the model does not take it for the current state. Check: snapshots of the system prompt.
- [x] 5. Describe the behaviour in `docs/usage.md`.

## Verification Criteria

- The second request of a conversation contains the same tools, system prompt and earlier messages as the first one, although a tracked file was added in between.
- A conversation that continues in another directory gets the files of that directory.
- A conversation stored by an earlier version loads and stores the list at its next prompt.
- The quality check passes.

## Decisions

- The data is stored and not the finished system prompt, so changed rules, skills and agents still reach the model.

## Potential Risks and Mitigations

1. **The model relies on an old list**
   Mitigation: the prompt names its age, and the agent can list and search files at any time.

## Alternative Approaches

1. Send the list as a message of each prompt: keeps the cache, but adds the list again and again.
