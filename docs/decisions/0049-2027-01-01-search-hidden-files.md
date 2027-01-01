# 0049: The search includes hidden files, but not ignored ones

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#433](https://github.com/aigentist/wissetty/issues/433)

## Decision

`fs_search` searches hidden files. `.git` and ignored files stay out unless `path` names them, and the result says so when nothing matches.

The rest of [0040](0040-2027-01-01-search-filters.md) stays: files are selected with the rules of `rg --glob` and `rg --type`, with these differences:

- A glob with a slash is relative to the searched `path`, not to the working directory.
- A leading `./` in a glob is accepted.
- A glob never brings back ignored files or `.git`.

Files that cannot be read are skipped, and the result for the model has their number.

## Reasons

- Projects keep important files in hidden directories, such as `.github/workflows`. An empty result without them made the model conclude that the text does not exist.
- Hidden files are few: 5 % more files in this repository and 0.7 to 1.5 % in three larger ones.
- Ignored files are often build output, which would fill the limited result.

## Rejected

- Only saying in the result that hidden files were skipped: it costs a second search.
- A parameter for hidden or ignored files: `path` already reaches them.
- Leaving out `.env`: a rule for single names is easy to miss. A project that keeps secrets there normally ignores the file.

## Consequences

A broad search can show lines of a `.env` file that no ignore rule excludes, also when a `read` rule denies the file.
