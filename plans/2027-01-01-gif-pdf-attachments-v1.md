# Attach GIF and PDF files and send PDFs as documents

## Objective

Issue #405. A user can attach GIF and PDF files with `@[path]`, as the `read` tool already opens them. A PDF reaches the model in the form that each provider documents, instead of as an image that the provider rejects.

## Out of Scope

- Audio, video, Word and Excel, conversion of other image types, page ranges and the file APIs of the providers, as in the issue.
- A PDF as an embedded resource of an MCP server stays a text note. An image from an MCP server is passed on with the type that the server names.
- A server that rejects a PDF although its model is not known as text-only: the error and its remedy are the same as for images and are already in `docs/tools.md`.
- A limit for the size of attached images. There is none today.
- Providers have further limits, such as five documents for Bedrock or a number of pages. Their error is shown.

## Status

- Done: nothing yet
- Next: task 1
- Open questions: none

## Implementation Plan

- [ ] 1. Share the detection of the file type. Move `detect_mime_type` from `crates/forge_services/src/tool_services/fs_read.rs` into a new module `crates/forge_services/src/visual_file.rs`. Add a function there that takes the path, the content and the PDF limit and returns no visual type for text, the MIME type for PNG, JPEG, WebP, GIF and PDF, and an error for any other `image/*` type that names the supported types. Tests in the module: each supported type by content and by extension in upper case, BMP, a text file that contains PDF data.
- [ ] 2. Use it in `read` (`fs_read.rs`). The PDF limit is 4,500,000 bytes, or `max_image_size_bytes` if that is higher; the limit for images stays. The error for a PDF names its limit. Tests: a PDF above 256 KiB is returned, one above the limit is an error, a higher setting raises the limit, a BMP is an error.
- [ ] 3. Use it in attachments (`crates/forge_services/src/attachment.rs`, `populate_attachments`), with the same PDF limit. A file above `max_file_size_bytes` is not loaded for the detection and takes the text path as today, so a huge log or video behaves as before. Tests: GIF, PDF, an image without extension, a PDF above the limit, a BMP, a text file above `max_file_size_bytes`.
- [ ] 4. Add `is_pdf` to `Image` in `crates/forge_domain/src/image.rs`. Let `ImageHandling` in `crates/forge_domain/src/transformer/image_handling.rs` also replace attached images and PDFs (`ContextMessage::Image`) by the text note when the model is text-only; today it does this only for tool results. Test: a context with an attached PDF and an attached image, for a text-only and for another model.
- [ ] 5. Anthropic: add a `Document` content block with the same base64 source in `crates/forge_app/src/dto/anthropic/request.rs`, including the places that set and read the cache control. Tests: the JSON of a PDF and of a PNG, and the cache control on a document.
- [ ] 6. OpenAI Chat: add a `File` part with `filename` and `file_data` as a data URL in `crates/forge_app/src/dto/openai/request.rs`, for attachments and tool values. Keep the vision header of Copilot for it in `crates/forge_repo/src/provider/openai.rs:177`, because PDFs have it today. Tests: the JSON of the part, and the header.
- [ ] 7. OpenAI Responses: send `input_file` with `filename` and `file_data` in `crates/forge_repo/src/provider/openai_responses/request.rs:353`. Test: the converted item of a PDF.
- [ ] 8. Bedrock: send a `DocumentBlock` with a text block in the same message, which the API requires, in `crates/forge_repo/src/provider/bedrock.rs:898`. Number the names by their order in the conversation (`document-1`), because they have to be neutral and should differ. Test: a context with two PDFs. Google already sends `inline_data` with the MIME type: add only a test for a PDF in `crates/forge_app/src/dto/google/request.rs`.
- [ ] 9. Update the tool description `crates/forge_domain/src/tools/descriptions/fs_read.md` and its snapshots, `docs/usage.md`, `docs/tools.md`, `docs/configuration.md` and `docs/experimental/images.md`. Record the limit and the form of storage in `docs/decisions/`.

## Verification Criteria

- The tests named in the tasks and all checks of `quality_check.py` pass.
- With a debug build, temporary data and a local stub server, a prompt with `@[file.pdf]` and `@[file.gif]` produces a request with a `file` part and an `image_url` part, and a BMP gives the error with the supported types and no request.

## Decisions

- A PDF stays in the type `Image` with its MIME type. Stored conversations already contain PDFs in this form and stay readable.
- The limit for PDFs is 4,500,000 bytes, the smallest documented limit of a provider (4.5 MB per document in Bedrock). Whoever raised `max_image_size_bytes` for larger PDFs keeps that.
- The file name sent is always `document.pdf`. The real path is already in the text of the prompt or in the tool call.
- A PDF counts as not accepted when the model is text-only. Few providers report PDF support, so a missing report says nothing.

## Potential Risks and Mitigations

1. **Real providers were not tested**
   Mitigation: the forms follow the documentation of the providers; the pull request says what was not tried.
2. **A PDF is sent again with each request of the conversation and uses many tokens**
   Mitigation: the docs say so; the cache control covers documents.

## Alternative Approaches

1. A separate document type in the domain: more changes, also in the stored conversations, without a visible benefit.
2. A new setting for the PDF limit: one more key for something that the existing setting can raise.
