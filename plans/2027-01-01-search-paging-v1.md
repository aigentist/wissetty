# Complete pages and readable content of fs_search

## Objective

An agent that reads a long search result in pages gets every result once, and the content of each result is right and readable. Closes #430 and a part of #431.

## Out of Scope

- Detection of binary files (#431) comes with the speed of the search (#432).
- Hidden files (#433).
- The user sees the first hits of the whole search, not of the page.
- Known limit: when the context before a match alone exceeds the byte limit, the cut entry does not show the match.

## Status

- Done: tasks 1 to 6
- Next: compare with `rg` on real data, review
- Open questions: none

## Implementation Plan

- [x] 1. Apply `offset` always and report the real range, in `crates/forge_app/src/truncation/truncate_search.rs`. A reason is given only when more results follow. Tests in the same file.
- [x] 2. Cut the first entry of a page at the byte limit instead of returning nothing, in the same file, so that a page always has a result and paging goes on. Tests in the same file.
- [x] 3. Show the name of the file when `path` is a file, in `crates/forge_app/src/utils.rs`. Test in the same file.
- [x] 4. Give each match its own context in `ContextSink`, in `crates/forge_services/src/tool_services/fs_search.rs`. Test in the same file.
- [x] 5. Shorten lines of more than 500 characters around the first match, with a mark on each cut side, in the same file. Test in the same file.
- [x] 6. Correct the descriptions of `head_limit` and `offset` in `crates/forge_domain/src/tools/catalog.rs` and the section about `fs_search` in `docs/tools.md`.

## Verification Criteria

- The steps of #430 and steps 1 to 3 of #431 give the expected result.
- The new tests fail on the old code.
- The pages of a search in this repository, put together, equal the result of `rg`.
- All checks of `run-quality-check` pass.

## Decisions

- The limit of a line is a constant, not `max_line_chars`: that setting is for `read`, and five lines of its 2000 characters would fill the 10 KiB of a result.
- A line is cut around the match, because the start of a minified file says nothing about it.

## Potential Risks and Mitigations

1. **The text for the model changes**
   Mitigation: the pull request lists each change.
