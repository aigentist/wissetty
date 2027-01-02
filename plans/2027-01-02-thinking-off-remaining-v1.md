# Turn thinking off for the remaining models (#182)

## Objective

When the user turns thinking off, models that think by default must be told so. #184, #260 and #281 did this for most providers. This change closes the open item about NVIDIA and documents the other open items of #182 as limits:

- Four more NVIDIA models get `chat_template_kwargs` with `enable_thinking: false`, as three others already do: Nemotron 3.5 Lightning, Nemotron 3 Nano Omni, Laguna XS 2.1 and Qwen4 35B A3B.

## Out of Scope

- DeepSeek V4 Pro on OpenCode Go: known limit. Decision 0019 asks for a check on the live gateway, and no account was available. If the gateway rejects `none`, requests that work today would fail.
- Routing policies of Requesty: the id does not say which model answers, and for Claude `none` turns on a thinking budget of 1024 tokens.
- Models of Requesty and GitHub Copilot that do not list the effort `none`: Copilot can reject the request and Requesty can choose another effort.
- Other NVIDIA models: no page documents a switch that turns thinking off.

## Status

Review round 2 gave GO. The code, the tests, `docs/providers.md`, decision 0019 and the known limit in the release notes are done.

Next step: open the pull request, then add the fix with its link to "Models and login" in `docs/releases/v1.4.0.md` (the docs test refuses a point without a link), and remove this plan before the merge.

## Implementation Plan

- [x] 1. In `crates/forge_app/src/dto/openai/transformers/pipeline.rs`, add the four ids to `is_nvidia_switch_model`: `nvidia/nemotron-3.5-lightning-30b-a3b`, `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning`, `poolside/laguna-xs-2.1` and `qwen/qwen4-35b-a3b`.
- [x] 2. In the table test of `crates/forge_app/src/orch_spec/orch_spec.rs`, add the four models to those that are told, and Step 5 Preview to those that are not. The conversion to the wire form has tests already and does not change.
- [x] 3. Update the table in `docs/providers.md`, and say there which cases cannot be turned off and why.
- [x] 4. Update the consequences in decision 0019, with the findings about the models left out.
- [ ] 5. Update the known limit in `docs/releases/v1.4.0.md` and add the fix to its notes.
- [x] 6. Run all quality checks. Only `test_end_of_a_long_turn_has_one_signal` in `crates/forge_main/tests/notifications.rs` failed; it fails now and then on an unchanged `main` too, because its delay starts before the program does.

## Verification Criteria

- With thinking off, the request for each of the four models carries `enable_thinking: false`, and the requests for the models left out carry no reasoning setting.
- With thinking on, no request changes.
- All quality checks pass.

## Decisions

Evidence, read on 2027-01-02 for every model in the live list of NVIDIA:

- **The four models:** the page of each on `build.nvidia.com` has a reasoning toggle for the hosted endpoint, and its "off" state sends `chat_template_kwargs` with `enable_thinking: false`.
- **Step 5 Preview:** its reference says that `enable_thinking: false` does not stop the reasoning.
- **Inkling 2 Small and Mini:** they accept the effort `none`, but the reference calls the effort a hint and says that the model still uses its internal computation. Nothing says that `none` turns thinking off.
- **GLM 5.3 Flash, Kimi K3.1 Pro and MiniMax M3.1 Flash:** the pages document no switch.

No model was called live, because no NVIDIA account was available.

## Potential Risks and Mitigations

1. **The hosted endpoint does not follow its own page.** The model then still thinks, as today. Removing a model again is one line.

## Alternative Approaches

1. Send the switch to all NVIDIA models: rejected, Step 5 Preview documents that it does not work there, and others may reject the field.
2. Send `none` to V4 Pro because the API of DeepSeek accepts it: rejected without a live check, see Out of Scope.
