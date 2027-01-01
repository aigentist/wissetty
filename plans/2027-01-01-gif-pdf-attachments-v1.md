# Attach GIF and PDF files and send PDFs as documents

## Objective

Issue #405. A user can attach GIF and PDF files with `@[path]`, as the `read` tool already opens them. A PDF reaches the model in the form that each provider documents, instead of as an image that the provider rejects.

## Out of Scope

- Audio, video, Word and Excel, conversion of other image types, page ranges and the file APIs of the providers, as in the issue.
- A PDF as an embedded resource of an MCP server stays a text note. An image from an MCP server is passed on with the type that the server names.
- A server that rejects a PDF although its model is not known as text-only: the error and its remedy are the same as for images and are already in `docs/tools.md`.
- A limit for the size of attached images. There is none today.
- Providers have further limits, such as five documents for Bedrock or a number of pages. Their error is shown.
- Known limit: text-only models get no PDF, although OpenRouter could convert it to text for them, partly for a fee. The `read` tool already refuses it today, and the issue asks for the same behaviour as for images.
- Known limit: an attached image above all size limits is handled as text and rejected. This needs a `max_file_size_bytes` that was lowered below the size of the image.
- Known limit: Claude in Bedrock may see only the text of a PDF. The current documentation of Anthropic and AWS names no condition for the visual part; older reports name citations.

## Status

- Done: tasks 1 to 9
- Next: open the pull request after release 1.3.0, then remove this plan
- Open questions: none

## Implementation Plan

- [x] 1. Share the detection of the file type. Move `detect_mime_type` from `crates/forge_services/src/tool_services/fs_read.rs` into a new module `crates/forge_services/src/visual_file.rs`. Add a function there that takes the path, the content and the PDF limit and returns no visual type for text, the MIME type for PNG, JPEG, WebP, GIF and PDF, and an error for any other `image/*` type that names the supported types. Tests in the module: each supported type by content and by extension in upper case, BMP, a text file that contains PDF data.
- [x] 2. Use it in `read` (`fs_read.rs`). The PDF limit is 4,500,000 bytes, or `max_image_size_bytes` if that is higher; the limit for images stays. The first size check, before the type is known, uses the highest of the three limits; a file that turns out to be text is then checked against the limit of today. The error for a PDF names its limit. Tests: a PDF above 256 KiB is returned, one above the limit is an error, a higher setting raises the limit, a BMP is an error, a text file between its limit and the PDF limit is an error.
- [x] 3. Use it in attachments (`crates/forge_services/src/attachment.rs`, `populate_attachments`), with the same PDF limit. A file above the highest of the three limits is not loaded for the detection and takes the text path as today, so a huge log or video behaves as before. Tests: GIF, PDF, an image without extension, a PDF above the limit, a BMP, a PDF with a low `max_file_size_bytes`, a text file above all limits.
- [x] 4. Add `is_pdf` to `Image` in `crates/forge_domain/src/image.rs`. Let `ImageHandling` in `crates/forge_domain/src/transformer/image_handling.rs` also replace attached images and PDFs (`ContextMessage::Image`) by the text note when the model is text-only; today it does this only for tool results. Test: a context with an attached PDF and an attached image, for a text-only and for another model.
- [x] 5. Anthropic: add a `Document` content block with the same base64 source in `crates/forge_app/src/dto/anthropic/request.rs`, including the places that set and read the cache control. Tests: the JSON of a PDF and of a PNG, and the cache control on a document.
- [x] 6. OpenAI Chat: add a `File` part with `filename` and `file_data` as a data URL in `crates/forge_app/src/dto/openai/request.rs`, with one conversion for all images and PDFs. A PDF from `read` also arrives there as a user message, because `ImageHandling` moves it out of the tool result before. Keep the vision header of Copilot for it in `crates/forge_repo/src/provider/openai.rs:177`, because PDFs have it today. Tests: the JSON of an attached PDF and of a PDF from `read` after `ImageHandling`, and the header.
- [x] 7. OpenAI Responses: send `input_file` with `filename` and `file_data` in `crates/forge_repo/src/provider/openai_responses/request.rs:353`. Test: the converted item of a PDF.
- [x] 8. Bedrock: send a `DocumentBlock` with a text block in the same message, which the API requires, in `crates/forge_repo/src/provider/bedrock.rs:898`. The loop over the messages of the request numbers the names by their order (`document-1`): AWS recommends a neutral name, and the Vercel AI SDK does the same because Bedrock refuses duplicate names. Test: a context with two PDFs gets two different names. Google already sends `inline_data` with the MIME type: add only a test for a PDF in `crates/forge_app/src/dto/google/request.rs`.
- [x] 9. Update the tool description `crates/forge_domain/src/tools/descriptions/fs_read.md` and its snapshots, `docs/usage.md`, `docs/tools.md`, `docs/configuration.md` and `docs/experimental/images.md`. Say that Claude uses the first frame of a GIF and OpenAI accepts only GIFs without animation, and that the limits of the providers still apply. Record the limit and the form of storage in `docs/decisions/`.

## Verification Criteria

- The tests named in the tasks and all checks of `quality_check.py` pass.
- With a debug build, temporary data and a local stub server, a prompt with `@[file.pdf]` and `@[file.gif]` produces a request with a `file` part and an `image_url` part, and a BMP gives the error with the supported types and no request.

## Decisions

- A PDF stays in the type `Image` with its MIME type. Stored conversations already contain PDFs in this form and stay readable.
- The limit for PDFs is 4,500,000 bytes by default, a cautious value: Bedrock documents 4.5 MB per document, with exceptions for PDFs on some models. Whoever raised `max_image_size_bytes` for larger PDFs keeps that.
- The file name sent to OpenAI is always `document.pdf`. The real path is already in the text of the prompt or in the tool call.
- A PDF counts as not accepted when the model is text-only. Few providers report PDF support, so a missing report says nothing.

## Potential Risks and Mitigations

1. **Real providers were not tested**
   Mitigation: the forms follow the documentation of the providers; the pull request says what was not tried.
2. **A PDF is sent again with each request of the conversation and uses many tokens**
   Mitigation: the docs say so; the cache control covers documents.

## Alternative Approaches

1. A separate document type in the domain: more changes, also in the stored conversations, without a visible benefit.
2. A new setting for the PDF limit: one more key for something that the existing setting can raise.
