# The spinner and streamed lines share a synchronized frame

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#383](https://github.com/aigentist/wissetty/issues/383)

## Decision

In terminals with synchronized output (DEC private mode 2026), erasing the waiting animation for output opens a frame, and the next tick of the animation ends it. So the finished line and the animation below it appear together. Without support, every byte stays as it was.

- Support is recognised from environment variables, once for each process. `TMUX` and `STY` turn it off, because the other variables then describe the terminal outside.
- `Screen` in `crates/forge_select` knows whether a frame is open, because its lock already orders ticks, output and questions.

**Rule:** after `pause_for_output`, call `resume`, or `pause` when the spinner must stay away. Otherwise the frame stays open and the terminal shows the output late.

## Reasons

- One tick was already a single write. The gap was between a line and the next tick: 0.2 ms at the median and up to 6 ms, measured with a debug build.
- Every `:` prompt is a new process. A question to the terminal would cost a round trip each time and take keys typed ahead from the shell.

## Rejected

- Asking the terminal with DECRQM: it recognises every terminal, but see above.
- Markers for every terminal: simplest, but the issue asks for unchanged bytes without support.
- A frame around each tick only: it does not close the gap.
- Drawing the animation directly after the output: a second place that draws it.

## Consequences

- Unknown terminals and WezTerm over SSH behave as before. A new terminal needs an entry in `is_synchronized` in `crates/forge_spinner/src/lib.rs`.
- The view of subagents still writes the markers for every terminal.
