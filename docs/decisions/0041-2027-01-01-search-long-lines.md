# 0041: The search cuts long lines around the match

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#431](https://github.com/aigentist/wissetty/issues/431)

## Decision

`fs_search` shows at most 500 characters of a line, around its first match, and says how many are missing on each side. The limit is a constant.

## Reasons

- One line of a minified file could fill the whole result of 10 KiB.
- The start of such a line says nothing about the match.

## Rejected

- The setting `max_line_chars`: it is for `read`, and five lines of its 2000 characters would fill the result.
