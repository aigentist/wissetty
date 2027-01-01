# 0044: The search reads files in parallel and stops within a file

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#432](https://github.com/aigentist/wissetty/issues/432), [#431](https://github.com/aigentist/wissetty/issues/431)

## Decision

- `fs_search` walks and searches a directory in one parallel walk, outside the threads of the async runtime. When its future is dropped, by the time limit or an interrupt, the walk ends and the next read of each file fails.
- In a directory, a zero byte makes a file binary, whatever its extension, as in `rg`. The search of the file ends there, and matches from blocks that were searched before stay. With `multiline`, only the start of the file and the matches are checked, also as in `rg`.
- A file named in `path` is checked only by its start and extension. A zero byte later in the file does not hide its matches.

## Reasons

- One task of the runtime for each file made the search 25 to 60 times slower than `rg`, and searching in the runtime kept the time limit from ending it.
- A second read only to detect binary files costs time and misses a zero byte after its first bytes.
- One damaged line in a log must not hide the log from an agent that asks for exactly this file.

## Rejected

- Running `rg`: it would need a binary for each release target.
- A stream of asynchronous tasks: it keeps the cost of a task for each file.
- Searching memory maps: a file that shrinks during the search can end the process.
