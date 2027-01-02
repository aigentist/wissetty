# Typed text is more important than the colors of the terminal

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#506](https://github.com/aigentist/wissetty/issues/506)

## Decision

Wissetty asks the terminal for its colors at the start of a turn, before the user types during it. On Unix it asks only as the foreground job, with a terminal on a standard stream, and while no typed text waits. Otherwise it uses the dark colors without remembering them, so a later call asks again. All code that needs the colors shares one query and its result, `detect_theme_mode` in `forge_markdown_stream`.

## Reasons

- The answer of the terminal follows typed text in the same input. Reading it drops the text, and the text makes the answer unreadable.
- A program cannot reliably put text back: Linux 6.2 and later can refuse `TIOCSTI`.
- The check is in the function and not only before the turn, because other output, such as the highlighted configuration, asks for the colors without a turn.
- The system stops a background job that changes the terminal, also one with all streams redirected, so that is checked first.
- The query waits only 100 ms. It comes after the one for images, because a late answer would end that one.

## Rejected

- **Only the check for typed text:** the colors would be dark whenever the user types during the first turn.
- **Only the earlier query:** text typed before the start would still be lost.
- **An own query instead of `terminal-colorsaurus`:** it needs an own parser for colors.

## Consequences

- When text was typed before the program starts, the colors of the first turn are dark.
- Text typed between the query and its answer is still lost.
- The query for inline images does not check for typed text yet.
- Windows has no check for typed text, only the earlier query.
