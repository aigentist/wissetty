# Leave out thinking that no longer matches the conversation

## Objective

Newer Claude models reject a thinking block when the system prompt, the tools or an earlier message has changed since it was made (issue #487). Wissetty leaves such blocks out, so a conversation goes on after an agent switch or a compaction.

## Out of Scope

- A warning at an agent switch and summaries written by the model (issue #162).
- A conversation that was already changed before the update. A compaction repairs it.
- Requests to the real API. They need the key of the user.

## Status

- Done: tasks 1 to 4, checked with the local stand-in server
- Next: task 5
- Open questions: none

## Implementation Plan

- [x] 1. Store in `Context` (`crates/forge_domain/src/context.rs`) the number of messages at the start whose reasoning is stale, and keep it in `ContextRecord` (`crates/forge_repo/src/conversation/conversation_record.rs`). Test: it survives a save.
- [x] 2. Move it behind the last answer when `set_system_messages` changes the prompt, when `ApplyTunableParameters` changes the tools in any way but their order, when a compaction replaces messages, and when `add_terminal_output` removes an excerpt. Test: one for each, and none moves it without a change.
- [x] 3. Leave out the reasoning of these messages as the first transformer in `crates/forge_app/src/orch.rs`, only for Claude models from 5.1 on. Test: the built request after each of the four changes.
- [x] 4. Put the images of tool results directly behind their results in `crates/forge_domain/src/transformer/image_handling.rs`. Today they are at the end of each request, so they move with every answer. Test: the start of the next request stays the same.
- [ ] 5. Record the decision, update the documentation and remove this plan.

## Verification Criteria

- The local stand-in server reports no changed block after an agent switch, a compaction during a turn and an image that a tool read.
- The next prompt to the same agent still sends its thinking back, also from a new process.
- All checks of `run-quality-check` pass.

## Decisions

- One number for each conversation instead of a fingerprint for each message: only four places change the history.
- The reasoning stays stored and is left out of the request only. Older models keep the current behaviour.

## Potential Risks and Mitigations

1. **A new place changes earlier messages and does not move the number**
   Mitigation: the decision record names the rule.
2. **Tools that differ after loading would drop reasoning in each turn**
   Mitigation: the stand-in server checks a second process with the same agent.
