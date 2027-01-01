# Stream ranged reads of text files instead of loading them

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#481](https://github.com/aigentist/wissetty/pull/481), fixing [#361](https://github.com/aigentist/wissetty/issues/361)

## Decision

A line range of a text file is read with the streaming `ForgeFS::read_lines_utf8`, not with the attachment path `ForgeFS::read_range_utf8`. The read tool puts no size limit on ranged text reads: it streams to the end of the file for the line count and the whole-file hash, and buffers only the requested lines, each capped at `max_line_bytes`. Other files are classified from a bounded probe of `max(max_image_size_bytes + 1, 64 KiB + 1)` bytes, and the one-byte lookahead in that probe decides whether the file is over the image limit from the read itself.

## Reasons

- The issue asks for reading a few lines of a file over the default 100 MiB limit. Streaming keeps memory bounded by the range and the cap per line, while the line count and the whole-file hash stay identical to a full read, so external-change detection keeps working.
- `ForgeFS::read_range_utf8` serves attachments and has a covered contract of its own: lossy decoding, `StartBeyondFileSize` errors, raw content on a full read. Ranging the tool through it would move that behaviour or fork it behind a flag.

## Rejected

- **Allowing ranges of large files with the old reader** keeps the whole file in memory and the size error in the way.
- **Reusing `read_range_utf8` with a mode flag** couples the attachment contract to the tool and drops the strict whole-file UTF-8 validation that the read tool needs for its error messages.
- **A stat next to the probe read** has a race between the two calls; the one-byte lookahead answers "is it over the limit?" from the same read, and the size in the error message stays cosmetic.
