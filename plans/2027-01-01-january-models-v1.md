# Remove the models that are switched off in January 2027

## Objective

The built-in model lists offer 14 models that their provider switches off between January 8 and January 28, 2027 (issue #490). After this change the lists of the five providers no longer offer them, so nobody picks one there and runs into an error from the provider a few days later. People who have already configured one keep working until the provider switches it off.

## Out of Scope

- Models with a later date: `gpt-5.1`, `gpt-5.3-codex` and `gpt-5.4-nano` (April 1), Claude Sonnet 4.5 (April 8) and Opus 4.5 (May 23) on Bedrock.
- Claude Opus 4.1, Opus 4 and Sonnet 4 in `vertex_ai_anthropic`: Google publishes no date for them.
- `gemini-3.6-flash` in `google_ai_studio`: Google has announced no date for it there.
- Gateways such as `opencode_zen`, `codex` and `vivgrid`: they have their own dates, which were not checked.
- Test data and rules for single models in the Rust code: they do not depend on the lists.

## Status

- Done: dates checked on the pages of the providers, issue #490, behaviour of a model that is missing from the list tried with a local server, tasks 1 and 2
- Next: task 3
- Open questions: none

## Implementation Plan

- [x] 1. Remove the 14 entries from `crates/forge_repo/src/provider/provider.json`, only in the named provider. Check: compare the model lists of all providers before and after, and run the tests of `forge_repo` and `forge_ci`.
  - `openai`: `gpt-4o`, `gpt-4o-2024-08-06`, `gpt-4o-2024-11-20`, `gpt-4o-mini`, `gpt-4o-mini-2024-07-18`, `gpt-4.1`, `gpt-4.1-2025-04-14`, `gpt-4.1-mini`, `gpt-4.1-mini-2025-04-14`
  - `claude_code`: `claude-opus-4-5-20251101`
  - `vertex_ai`: `gemini-3.6-flash`
  - `vertex_ai_anthropic`: `claude-opus-4-5@20251101`
  - `bedrock`: `anthropic.claude-opus-4-1-20250805-v1:0`, `us.anthropic.claude-opus-4-1-20250805-v1:0`
- [x] 2. Extend the point "The provider does not know the model" in `docs/providers.md`: models are removed from the list shortly before their provider switches them off, and a configured one works until then. Check: the documentation tests in `crates/forge_ci/tests/docs.rs`.
- [ ] 3. Open the pull request with `Closes #490` as described in `.wissetty/skills/create-pull-request/SKILL.md`.
- [ ] 4. Remove this plan in the last commit before the merge.

## Verification Criteria

- The comparison of the pairs of provider and model shows exactly the 14 removed entries and no other change.
- `wissetty list model`, with test credentials for only the five affected providers, no longer shows these pairs, and still shows the replacements `gpt-6-luna`, `claude-opus-5-6` and `gemini-4-hydrogen`.
- The quality checks of the project pass.

## Decisions

- The entries are removed now and not on the day of each date. People update at different times, and a model that has less than four weeks left is not a useful new choice.
- No date field for the entries. It would hide a model exactly on its day, but needs a new field in a type that is shared with the configuration, and removing entries has been enough so far (commit `943562159`).

## Potential Risks and Mitigations

1. **Someone has one of the models configured**
   Mitigation: it keeps working. `tool_supported` is on in the default configuration (`crates/forge_config/.wissetty.toml:22`), so tools stay available. The context window counts as unknown, so by default a conversation with one of the five Claude and Gemini models is compacted at 89,600 instead of 100,000 tokens (`crates/forge_domain/src/agent.rs:260`). Nothing changes for the nine OpenAI models, whose window is listed as 128,000 tokens.
2. **Someone wants to choose one of them again before the date**
   Mitigation: `config set model` refuses it, but `model_id` in the configuration file still accepts it. This is a known limit for at most four weeks.
