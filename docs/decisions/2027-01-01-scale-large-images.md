# Large images are sent as a smaller JPEG

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#388](https://github.com/aigentist/wissetty/issues/388), [#488](https://github.com/aigentist/wissetty/pull/488)

## Decision

A PNG, JPEG or WebP above `max_image_size_bytes` is decoded and encoded as a JPEG with quality 85, as an attachment and with the tool `read`. If that is not enough, both sides shrink until it fits. A file within the limit is sent unchanged and never decoded. The content hash of the file stays the hash of the original.

## Reasons

- Resolution matters more for reading text in a screenshot than slight artefacts. PNG has no quality setting, so it would lose many more pixels, and the WebP encoder of the crate `image` is lossless only.
- The services that read the file scale it, so the stored conversation is small too.
- The size in pixels and the memory (20000 pixels for each side, 256 MiB) are checked before the pixels are decoded, and one image is scaled at a time. So a small file cannot use up the memory, and many attachments do not multiply the memory for decoding. The files themselves are still all read at once.
- The detector for changed files compares the hash with the file on disk. It gets the hash without scaling, because it reads every known file at the start of each turn.

## Rejected

- **`imageops::resize`:** slightly more even letters, but 1.2 GB of memory for a photo with 64 megapixels where `thumbnail` needs 340 MB.
- **PNG first and JPEG second:** sharper for simple graphics, but two encodings for each attempt and results that are hard to predict.
- **Counting the longer base64 text:** closer to the limits of the providers, but it would change images that are sent unchanged today.
- **Checking the dimensions of files within the limit:** Wissetty does not decode them, so they cannot use up its memory.

## Consequences

- Transparent parts become white, and an animated WebP becomes its first picture.
- A photo that needs more than 256 MiB decoded is refused, for example one with 108 megapixels.
- A GIF above the limit stays an error of `read`. PDFs have [their own limit](2027-01-01-pdf-as-document.md).
