# Turn thinking off for the remaining models (#182)

## Objective

When the user turns thinking off, models that think by default must be told so. #184, #260 and #281 did this for most providers. This change closes the open items of #182 for which there is evidence, and documents the rest as limits of the providers:

- OpenCode Go: DeepSeek V4 Pro gets `reasoning_effort: "none"`, as V4 Flash already does.
- NVIDIA: Nemotron 3.5 Lightning, Nemotron 3 Nano Omni and Laguna XS 2.1 get `chat_template_kwargs` with `enable_thinking: false`, as three other models already do.

## Out of Scope

- Routing policies of Requesty: the id does not say which model answers, and for Claude `none` turns on a thinking budget of 1024 tokens.
- Models of Requesty and GitHub Copilot that do not list the effort `none`: no documented way to turn thinking off for them was found.
- Other NVIDIA models: Step 5 Preview documents that `enable_thinking: false` does not stop its reasoning. For the others no switch was found in the documentation of the hosted endpoint, or its page could not be found.
- Other models of OpenCode Go, and adding new models to its built-in list.
- A setting that lets the user name more models.

## Status

Planned. The evidence is collected, no code is changed yet.

Next step: task 1.

## Implementation Plan

- [ ] 1. In `crates/forge_app/src/dto/openai/transformers/pipeline.rs`, let `needs_reasoning_off` accept `deepseek-v4-pro` for OpenCode Go, and add the three ids to `is_nvidia_switch_model`: `nvidia/nemotron-3.5-lightning-30b-a3b`, `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` and `poolside/laguna-xs-2.1`. Adapt the doc comment about the evidence.
- [ ] 2. In the table test of `crates/forge_app/src/orch_spec/orch_spec.rs`, move DeepSeek V4 Pro to the models that are told, and add the three NVIDIA models there and Step 5 Preview to those that are not. The conversion to the wire form has tests already and does not change.
- [ ] 3. Update the table in `docs/providers.md`, and say there which cases cannot be turned off and why.
- [ ] 4. Update decision 0019: the evidence for the new models, and the consequences.
- [ ] 5. Update the known limit in `docs/releases/v1.4.0.md` and add the fix to its notes.
- [ ] 6. Run all quality checks.

## Verification Criteria

- With thinking off, the request for each of the four models carries its switch, and the requests for Step 5 Preview, Kimi K3.1 Pro, a routing policy of Requesty and Claude on Requesty carry no reasoning setting.
- With thinking on, no request changes.
- All quality checks pass.

## Decisions

Evidence for each model, read on 2027-01-02:

| Model | Evidence |
| --- | --- |
| DeepSeek V4 Pro | The API reference of DeepSeek lists `none` for it ("disables thinking mode"). On OpenCode Go, `none` was confirmed live for V4 Flash only. Live tests by others on OpenCode Zen, the sister gateway, show that it accepts `none` for V4 Flash. **V4 Pro on the gateway was not tested live: no account was available.** The live model list of OpenCode Go names only `high` and `max` for V4 Pro. |
| Nemotron 3.5 Lightning | The NVIDIA reference of the hosted endpoint has an example with `enable_thinking: false`. |
| Nemotron 3 Nano Omni | The NVIDIA reference shows `enable_thinking: true` in `chat_template_kwargs`; the model card of NVIDIA says that `false` turns reasoning off. |
| Laguna XS 2.1 | The NVIDIA reference shows `enable_thinking: true` in `chat_template_kwargs`; the model card of Poolside says that `false` turns thinking off. |

- The models stay named in the code. Wissetty uses a built-in model list for OpenCode Go, so the effort levels in the live list do not reach it.

## Potential Risks and Mitigations

1. **OpenCode Go rejects `none` for V4 Pro.** Then requests with thinking off fail for this model, while today they work but think. Mitigation: a check with an account before the release. Removing the model again is one line.
2. **The model list of NVIDIA changes.** An id that no longer exists is never sent.

## Alternative Approaches

1. Send the switch to all NVIDIA models: rejected, Step 5 Preview documents that it does not work there, and others may reject the field.
2. Leave V4 Pro out until somebody tests it live: the safer choice if the evidence above is not enough.
