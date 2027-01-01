# Let `read` open images when the input modalities are not known

## Objective

Issue #426: servers such as vLLM do not say whether a model accepts images. Wissetty then keeps an empty list, which means "not known". Attachments reach such a model, and images of tools follow the rule "send unless the model is known to accept only text" (`Model::is_text_only`, `crates/forge_domain/src/model.rs:67`, used in `crates/forge_app/src/orch.rs:252`). The tool `read`, its description and the model lists must follow the same rule, so that a model with vision can open images without extra configuration.

## Out of Scope

- Finding out the modalities of a model that the server does not report.
- Other rules for attachments or MCP images. They already follow the rule.
- PDF support of single providers (#405).
- Which model is checked: `get_current_model` (`crates/forge_app/src/tool_registry.rs:447`) takes the model of the active agent, also for a subagent with another model. This is so today and not part of #426.

## Status

- Done: tasks 1 to 5. With vLLM, `read` showed the image in 6 of 6 runs. A stub server that rejects images broke the conversation, and declaring the model as text-only repaired it.
- Next: pull request
- Open questions: none

## Implementation Plan

- [x] 1. In `ToolRegistry::validate_tool_modality` (`crates/forge_app/src/tool_registry.rs:586`), return the error only when a model is found and `is_text_only` is true. The text for unknown modalities in the error is no longer reachable and is removed.
  - Tests in the same file: a model with an empty list and a missing model are accepted for an image. The existing test for a text-only model stays. `test_validate_tool_modality_with_no_model` changes from error to success, see Decisions.
- [x] 2. Show the lines about images and PDFs in the description of `read` by the same rule. Add a boolean field for a known text-only model to `SystemContext` (`crates/forge_domain/src/system_context.rs:94`), fill it with `is_text_only` in `get_system_tools` (`crates/forge_app/src/tool_registry.rs:502`), and use it in `crates/forge_domain/src/tools/descriptions/fs_read.md:9` instead of `contains`. The literal in `crates/forge_app/src/system_prompt.rs:122` lists every field and sets it to `false`, as it sets no model.
  - Tests: the description for a model with an empty list equals the one for a vision model. The snapshots without a model now have the lines, the ones for a vision and a text-only model stay the same. Snapshots with the raw template text change only in the condition.
- [x] 3. In `crates/forge_main/src/ui.rs:1947` and `:3841`, replace the two copies by one function that returns `[yes]`, `[no]` or, for an empty list, `[empty]` as for `Tools`. A unit test covers the three cases.
- [x] 4. Update `docs/tools.md` (the table and the section `read`): images are sent unless the model is known to accept only text. Say there how to declare a text-only model with `input_modalities`, because that is the way out when a server rejects images, and link to the model list in `docs/providers.md:155`. Mention `[empty]` in `docs/cli.md:106`.
- [x] 5. Try the build of this branch: `list models` and `read` with a model on vLLM, and a local stub server that rejects images, to see what a text-only model with unknown modalities does and whether declaring it as text-only repairs the conversation. Record the result here and in the pull request.

## Verification Criteria

- With a model on vLLM and no modalities in the configuration, `read` returns the image and `list models` shows `image [empty]`.
- With `input_modalities = ["text"]`, `read` still refuses an image with the error of today and the description does not mention images.
- All checks of `run-quality-check` pass.

## Decisions

- A missing model counts as not known and is allowed. It happens when the model is not in the list of the provider or the list cannot be loaded. Attachments are also sent when the model is not in the list.
- The condition of the template gets its value from `is_text_only`, so the rule exists once. A condition in the template itself fails: the templates are rendered in strict mode, where `not` is an error for a missing model.

## Potential Risks and Mitigations

1. **A text-only model with unknown modalities gets an image from `read`, and the server rejects the request.** The image stays in the conversation, so later requests fail too. The same happens today with an attachment.
   Mitigation: `input_modalities = ["text"]` in the configuration replaces the images of tools by a note, also in an existing conversation (`crates/forge_domain/src/transformer/image_handling.rs:58`). Known limits, which exist today for images of MCP tools or attachments: attached images stay, and for a model without native tool calls `TransformToolCalls` turns the image into a message before the note can replace it. A new conversation helps in both cases. Task 5 checks this and task 4 documents it.
