# Correct results of fs_search

## Objective

`fs_search` finds what `rg` finds with the same glob, type and multiline arguments in the cases of #428, one bad file no longer ends the search (#429), and the same call returns the same order (part of #430).

## Out of Scope

- `offset`, `display_lines` and the description of `head_limit` (rest of #430), context and long lines (#431): next pull request
- Speed, cancellation and binary detection (#432), hidden files (#433): later pull requests
- Reading files whose name is not valid UTF-8: the walker returns names as `String`, so they only count as not readable; the walk of #432 can read them
- Directories that cannot be listed: the walker hides these errors, also for #432
- A glob that starts with `#` is a comment and `?` matches one byte, both as in `rg`

## Status

- Done: tasks 1 to 7
- Next: review of the code, all checks, then the pull request
- Open questions: none
- Review of the plan: one round, no open blocking finding

## Implementation Plan

- [x] 1. Replace `glob::Pattern` in `crates/forge_services/src/tool_services/fs_search.rs` with one `ignore::overrides::Override` for each search, applied to the relative paths of the walk and to their parent directories, so that `!vendor` works. An invalid glob is an error, also when `path` is a file. `type` applies unless a positive glob matched. Test: one case for each glob in #428.
- [x] 2. Do not apply `glob` and `type` when `path` is a file, as `rg` does. Test: a file with a glob that does not match.
- [x] 3. Set `multi_line` on the `Searcher`, and without `multiline` the line terminator on the matcher, so that a literal `\n` is an error. With `multiline`, adjacent matches arrive as one block: count the matches in it and number each line. Tests: a match across lines and two adjacent matches in all output modes, `^` and `$` in the middle of a file, the error.
- [x] 4. Accept any bytes in place of the `UTF8` sink, which fails on other encodings. Test: a line in ISO-8859-2 in all output modes.
- [x] 5. Read the files in one loop instead of three. A file that fails in the binary check or in reading is counted and skipped, but is an error when it is the `path`. Add the number to `SearchResult` and, when it is not zero, to the result for the model in `crates/forge_app/src/operation.rs`, also when nothing was found. Tests: an unreadable file next to a good one, only an unreadable file, a snapshot of the text.
- [x] 6. Sort the files by path. Test: the order of the matches.
- [x] 7. Describe the behaviour in `docs/tools.md`, and in the schema of `glob` what a path in it is relative to.

## Verification Criteria

- Every row of the table in #428 and every case in #429 has a test that fails on `main`.
- All checks of `run-quality-check` pass.

## Decisions

- The `Override` is only an additional filter after the walk. Passed to the walker, a glob such as `*` would bring back ignored files.
- A glob with a `/` is relative to the searched directory, not to the working directory as in `rg`. Without `path` both are the same. With `path: sub`, the glob `src/**` would otherwise silently find nothing. The review preferred the working directory because the schema names `rg`; the schema now says what applies.
- A leading `./` in a glob is accepted, because #428 names it and `rg` silently finds nothing.
- No second matcher to keep the old meaning of `#` and `?` in file names.
- The result has a number of unreadable files and not their names: many names would fill the limited result.

## Potential Risks and Mitigations

1. **The text for the model changes**
   Mitigation: one attribute, only when a file was skipped, and one sentence in the schema of `glob`.
