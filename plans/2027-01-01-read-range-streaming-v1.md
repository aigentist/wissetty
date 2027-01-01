# Stream the read tool so ranges work on files of any size

## Objective

Fix issue #361: the `read` tool rejects a small line range of a text file larger than `max_file_size_bytes` (100 MiB default) and loads whole files into memory below the limit. After the change, a range within `max_read_lines` can be read from a text file of any size, memory depends on the requested range, and the whole-file hash and total line count stay identical to today for every input that works today. The design was reviewed with codex in three rounds and received GO.

## Out of Scope

- `ForgeFS::read_range_utf8` and the attachment service keep their exact contract (lossy decode, out-of-range error, full-content case); they are not touched.
- No release-notes entry: `docs/releases/` has no draft for the next release yet.
- Exact `infer` detection for signatures that extend beyond the 64 KiB probe of an over-limit file (documented as a known limit).

## Status

- Done: tasks 1-5 (implementation, docs, tests, quality checks green except two pre-existing environment-dependent failures on main: `forge_config::test_read_session_from_old_env_vars` reads the local provider config and the `forge_main` acp tests need a provider login)
- Next: open the pull request after the current release ships
- Open questions: none

## Implementation Plan

- [x] 1. Add streaming line reader to forge_fs
  New `ForgeFS::read_lines_utf8(path, start_line, end_line, max_line_bytes)` in a new `crates/forge_fs/src/read_lines.rs` plus domain types `ReadLinesOutput` and `LineText` (fields `text`, `truncated`) in `crates/forge_domain`. Reads 64 KiB chunks: incremental SHA-256 over raw bytes, strict whole-file UTF-8 validation with a carried incomplete tail (incomplete sequence at EOF fails too), `str::lines` line semantics (split on `\n`, strip one `\r` before it, unterminated last line counts, no extra line after a trailing newline). Keeps only lines in the clamped range; a kept line buffers at most `max_line_bytes` bytes cut at a char boundary, and `truncated` counts discarded content after CRLF normalisation (a terminator `\r\n` never triggers the flag). If `start_line` exceeds the line count, returns the last line, buffered as a bounded candidate from the first line on. Empty file gives no lines and total 0. Error context for invalid UTF-8 matches today's message.
  Test: real temp files in the same file - ranges, start beyond EOF, empty file, unterminated line, CRLF and `\r\r\n`, multibyte UTF-8 and `\r\n` split across the 64 KiB boundary, invalid UTF-8 before and after the range and at EOF, NUL-containing valid UTF-8, cap produces `truncated`, hash equals the whole-file hash, multi-chunk file over 128 KiB.

- [x] 2. Add bounded prefix read to forge_fs
  New `ForgeFS::read_prefix(path, len)` returning at most `len` bytes from the start (open, `take`, read to end). No binary detection here; the read tool keeps accepting valid UTF-8 that contains NUL bytes.
  Test: prefix shorter than the file, prefix longer than the file, empty file.

- [x] 3. Extend FileReaderInfra additively
  In `crates/forge_app/src/infra.rs` add `read_lines_utf8` and `read_prefix` to `FileReaderInfra`. `range_read_utf8` keeps its signature. Update all implementors: real delegates in `crates/forge_infra/src/fs_read.rs` and `crates/forge_infra/src/forge_infra.rs`, pass-through in `crates/forge_repo/src/forge_repo.rs` and `crates/forge_repo/src/skill.rs`, and the test mocks in `crates/forge_repo/src/provider/provider_repo.rs`, `crates/forge_services/src/attachment.rs`, `crates/forge_services/src/command_hook.rs`, `crates/forge_services/src/mcp/manager.rs`, `crates/forge_services/src/policy.rs`, `crates/forge_services/src/tool_services/fs_write.rs`. Mocks mirror the semantics on stored bytes (strict UTF-8, lines semantics, clamp, cap flag, whole-content hash); chunk-boundary coverage lives in the forge_fs tests of task 1.
  Test: workspace compiles; existing tests unchanged and green.

- [x] 4. Rework ForgeFsRead::read
  In `crates/forge_services/src/tool_services/fs_read.rs`: remove the initial size check at line 135; for a known text extension (including `.ipynb`) go straight to the text path; otherwise read a probe with `read_prefix` of `max(max_image_size_bytes + 1, 64 KiB + 1)` bytes (overflow-safe) and run the unchanged `detect_mime_type` on it. Visual: if the probe length is within `max_image_size_bytes` the probe is the whole file, so return `Image::new_bytes(probe)` after the existing size check with its context messages; if the probe hit the lookahead, the file exceeds the limit and the size error fires (stat only renders the byte count in the message). Non-visual goes to the text path: `resolve_range`, then `read_lines_utf8` with cap `max_line_chars.saturating_mul(4)`, rebuild `FileInfo::new(start_line, end_line, total_lines, content_hash)` with the resolved positions, and render each line with `truncate_line` extended by an `overflowed` flag that forces the truncation note (parity for a line whose visible text is at or below the limit while bytes were discarded, and for limit 0). Join with `\n` after truncation.
  Test: existing service tests stay green; new ones for the `a` + rocket emoji line at limit 1 (note forced, prefix `a`), blank and nonempty lines at limit 0, extensionless `%PDF-1.4` with a tiny configured image limit (mock config override) gives the PDF size error, probe-based image detection, and FileInfo parity.

- [x] 5. Update documentation
  `docs/tools.md`: read section states that text files of any size can be read (streamed, memory follows the range), corrects the wrong claim that a wider range is an error (it is clamped, like `resolve_range` and the tool doc comment in `fs_read.rs` say), and keeps the image/PDF limit. `docs/configuration.md`: reword `max_file_size_bytes` to the file-viewer limit, since `read` no longer uses it.
  Test: statements checked against the code; `forge_ci` docs check passes.

## Verification Criteria

- `python3 .wissetty/skills/run-quality-check/scripts/quality_check.py` passes on the branch.
- A range of lines 4005-4010 can be read from a generated text file larger than 100 MiB through the service on the real filesystem, and peak memory stays near the range size, not the file size.
- Every file readable today produces byte-identical content, FileInfo and hash from the read tool; every file erroring today (invalid UTF-8, visual over the image limit) errors with the same message.

## Decisions

- New strict streaming entry point instead of changing `ForgeFS::read_range_utf8`, so the attachment contract and its tests stay untouched (codex round 1).
- Explicit `LineText` boundaries with a `truncated` flag instead of re-splitting joined text, so a trailing blank line and `\r\r\n` survive (codex round 2).
- One-byte-lookahead probe decides visual size from the read itself, killing the stat/read race; 64 KiB floor keeps short signatures and practical ftyp boxes exact (codex round 2 and 3).
- The read tool keeps no size limit for text: the issue asks for any-size ranged reads, and the file still streams to the end for hash and line count.

## Potential Risks and Mitigations

1. **Reading to EOF adds latency for huge files on every read and on change detection.**
   Mitigation: accepted by the issue; I/O is sequential 64 KiB chunks, memory stays bounded. Can be revisited later with a cheaper change detector if needed.
2. **MIME parity for signatures beyond the probe of an over-limit file.**
   Mitigation: 64 KiB floor covers every practical `infer` matcher; documented as a known limit.
