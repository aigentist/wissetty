# Fast search that can be stopped

## Objective

`fs_search` is about as fast as `rg`, ends soon after the time limit or an interrupt, also in the middle of a large file, and skips files that turn out to be binary while they are read (#431, #432).

## Out of Scope

- Hidden files (#433).
- `WalkerInfra`: skills, delegation and file discovery keep using it unchanged.
- Known limit: a `multiline` search needs the whole file in memory. Reading it can be stopped, matching one file cannot.

## Status

- Done: tasks 1 to 5. Codex: 430 ms before, 14 ms after, `rg` 18 ms. Firefox: 17 to 24 s before, 0.36 s after, `rg` 0.40 s
- Next: review
- Open questions: none

## Implementation Plan

- [x] 1. Add `visit_files` to `forge_walker`. It walks a path in parallel with the same selection as `Walker` and gives each file to a visitor of its thread, as a path and a reader that opens the file at the first read. When the future is dropped, a flag ends the walk and makes the next read fail. Tests: same files as `Walker`, a named file, a dropped future stops reading within a file.
- [x] 2. Add the trait `FileVisitorInfra` to `crates/forge_app/src/infra.rs` and delegate it in `ForgeInfra` and `ForgeRepo`.
- [x] 3. Search in the visitors in `crates/forge_services/src/tool_services/fs_search.rs`: filter by path first, so that other files are never opened, search the reader with `BinaryDetection::quit(0)`, and sort the results by path afterwards. Tests: the file `late.dat` of #431, a zero byte in a file with a text extension, UTF-16.
- [x] 4. Update `docs/tools.md` and record the decision in `docs/decisions/`.
- [x] 5. Measure before and after on openai/codex and Firefox, and compare the results with `rg`.

## Verification Criteria

- The search of openai/codex and of Firefox takes at most about twice as long as `rg`.
- The repro of #432 with a 600 MB file returns at its limit of 300 ms with an error.
- The comparison with `rg` shows no new difference.
- All checks of `quality_check.py` pass.

## Decisions

- Binary files follow `rg`: the search of a file ends at the first zero byte, whatever its extension, and matches from earlier blocks stay.
- A file named in `path` keeps the previous check. Otherwise one zero byte at the end of a log would hide all its matches.

## Potential Risks and Mitigations

1. **The selection of files differs from the other tools**
   Mitigation: both walks use the same builder.

## Alternative Approaches

1. Running `rg`: needs a binary for each of the nine release targets.
2. Reading files as a stream of asynchronous tasks: keeps the cost of a task for each file.
