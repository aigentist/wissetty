# Scale down large images before they are sent

Issue: #388

## Objective

A PNG, JPEG or WebP above `max_image_size_bytes` reaches the model below this limit, both as an `@[...]` attachment and with the tool `read`. Today `read` refuses such a file and an attachment is sent in full size. The user sees one line with the old and the new size. The file on disk does not change.

## Out of Scope

- PDFs, images from MCP tools, new formats and cropping, as in the issue. GIF and every other type keep the error of `read` above the limit.
- A new setting. The limit that exists counts the bytes of the image file, not the longer base64 text, as `read` does today.
- Known limit: a scaled image is always a JPEG, so transparent parts become white and an animated WebP becomes its first picture.
- Known limit: a photo that needs more than 256 MiB decoded, for example 108 megapixels, is refused with an error.
- Known limit: `read` still refuses every file above the larger of `max_file_size_bytes` (100 MiB by default) and the image limit before it knows the type. Attachments have no such check today and get none.

## Status

- Done: tasks 1 to 9, all checks pass, trial with a PNG of 1.8 MiB successful
- Next: review of the code; the pull request is opened after release 1.3.0 is published
- Open questions: none

## Implementation Plan

- [x] 1. Make `image` a workspace dependency with the version and features that `crates/forge_main/Cargo.toml:68` has, and use it in `forge_services`. The crate is already part of the program, so the lock file gets no new package.
- [x] 2. Let `Image` in `crates/forge_domain/src/image.rs` say that it was scaled: an optional value with the size before and after, set by the code that scales and skipped by serde, so that stored conversations stay the same. It also gives the text of the line for the user. Tests: the text, and that the value is not serialized.
- [x] 3. Add a module `image_scale.rs` to `crates/forge_services/src` with one async function that takes the bytes, the MIME type and the limit and returns an `Image`.
  - At or below the limit the bytes are used unchanged. This also holds for extreme dimensions: the issue wants a file below the limit sent unchanged, and Wissetty does not decode it, so it cannot use up the memory.
  - Above it, the image is decoded like in `decode` of `crates/forge_main/src/inline_image.rs`: sides of at most 20000 pixels and 256 MiB are checked before the pixels are read. Then the EXIF orientation is applied, transparency is put on white and the result is encoded as JPEG with quality 85. If this alone is enough, the image keeps its full resolution.
  - While the result is above the limit, both sides shrink by the same factor, estimated from the size of the last result, always starting from the decoded original. After a fixed number of attempts it fails.
  - The work runs in `spawn_blocking` and one image at a time in the process, because several attachments or reads run in parallel and each can need some hundred MiB.
  - Errors say what happened and that a smaller image or a higher `WISSETTY_MAX_IMAGE_SIZE_BYTES` helps.
  - Tests: PNG, JPEG and WebP end below the limit with the same ratio; a JPEG with EXIF orientation comes out upright; transparency is white; a small image is unchanged; damaged data, extreme dimensions in a small file and a limit that cannot be reached fail.
- [x] 4. Use it in `ForgeFsRead::read` (`crates/forge_services/src/tool_services/fs_read.rs`) for the three types. The check of the image limit stays for all other visual content. The content hash keeps its format, the hash of the data URL of the original file, so that stored conversations see no change. Tests: a large PNG is scaled and has the hash of the original, a large GIF and a large PDF still fail.
- [x] 5. Keep change detection cheap. `FileChangeDetector` (`crates/forge_app/src/file_tracking.rs`) reads every tracked file at the start of each turn only for its hash and would scale every image again. Add a method for the hash alone to `FsReadService`, by default taken from `read`, which `ForgeFsRead` answers for the three types without scaling. The implementation for all `Services` in `crates/forge_app/src/services.rs` must forward it, otherwise the default is used. Depends on 4. Tests: the hash of a large image is the one of the original file, and the hash of a text equals the one from `read`. The second turn of the trial covers the detector.
- [x] 6. Use the function for image attachments in `crates/forge_services/src/attachment.rs`. Tests: a large image is scaled, a damaged large image fails with its path in the error.
- [x] 7. Show the line.
  - `read`: in `crates/forge_app/src/fmt/fmt_output.rs`, where `FsRead` returns nothing today.
  - Attachments: `UserPromptGenerator` returns the lines next to the conversation. `app.rs` and the function `add_message` in `user_prompt.rs` add them to the warnings that they already pass on to the user. The test runner `orch_runner.rs` follows the new return type.
  - Tests: the output of `FsRead` with and without scaling, and the lines of a prompt with a scaled attachment.
- [x] 8. Update `docs/usage.md`, `docs/tools.md`, `docs/configuration.md`, and the description of the setting in `crates/forge_config/src/config.rs` and `wissetty.schema.json`. Add a decision record for the format, the limits and the hash.
- [x] 9. Run all checks. Try the real program with a local test server and temporary data: a large screenshot as an attachment and with `read`, a second turn without a false notice about changed files, and a damaged file.

## Verification Criteria

- The request that the test server gets for a PNG of about 2 MB has an image of at most 262144 bytes, in both ways, with the same ratio.
- The user sees the file, the old and the new size once for each scaled image.
- The checksum of the file on disk is the same before and after.
- An image above the limit that is damaged or has extreme dimensions sends no request with this image and gives an error that names the reason.
- All checks of `quality_check.py` pass.

## Decisions

- Always JPEG: PNG has no quality setting, so a screenshot would have to lose many more pixels to fit, and the WebP encoder of the crate is lossless only. Resolution matters more for reading text than slight artefacts.
- Scaled in the services that read the file, not before the request: the stored conversation stays small too.
- The size is carried by `Image`, because both ways already pass this type to the place that shows the line.

## Potential Risks and Mitigations

1. **Small text becomes unreadable**
   Mitigation: the line tells the user, and the documentation names the setting.

## Alternative Approaches

1. Try PNG first and JPEG second: sharper for simple graphics, but two encodings for each attempt and results that are hard to predict.
2. Count the base64 text: closer to the limits of providers, but it would refuse images that are sent unchanged today.
