# 0040: The search filters files like ripgrep, relative to the searched path

- **Date:** 2027-01-01
- **Status:** replaced by [0049](0049-2027-01-01-search-hidden-files.md)
- **Source:** [#428](https://github.com/aigentist/wissetty/issues/428)

## Decision

`fs_search` selects files with the rules of `rg --glob` and `rg --type`, from the same library, with three differences:

- A glob with a slash is relative to the searched `path`, not to the working directory.
- A leading `./` in a glob is accepted.
- A glob never brings back ignored or hidden files.

Files that cannot be read are skipped, and the result for the model has their number.

## Reasons

- Models know ripgrep, and the description of the tool names it. A glob that is understood differently gives an empty result, and the model concludes that the text does not exist.
- With `path: sub`, models write `src/**` and mean `sub/src`. In ripgrep this silently finds nothing, and so does `./src/**`.
- In ripgrep `--glob '*'` also searches ignored files. Models send `*` to mean "every file", and build output would fill the limited result.

## Rejected

- Globs relative to the working directory: the same as ripgrep, but silently empty with a `path`.
- A second matcher for file names with `#` at the start or with `?` for a character of several bytes: both are rare and behave as in ripgrep.
- The names of the files that cannot be read: many names would fill the limited result.
