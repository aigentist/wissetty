# Tool layout

Every call of a tool, an MCP server or an agent gets the same header, with its output indented below. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn the tool layout on or off

For one start:

```bash
WISSETTY_TOOL_LAYOUT=true wissetty
```

In [ZSH](../zsh.md) and [Bash](../bash.md), for all `:` prompts of the current shell:

```bash
export WISSETTY_TOOL_LAYOUT=true
```

Permanently, choose **Tool layout** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
tool_layout = true
```

## What you see

```text
✻ Thinking
  The test fails because the token is read twice.
  I compare the two places first.
  Then I run the tests again.

● Execute  cargo test
  │ error: test failed
  ✗ exit code 101 · took 42s

● Search  'read_token' in src
  │ 7 matches in 2 files
  │ src/parser.rs:12  let token = read_token(input);
  │ src/parser.rs:40  let next = read_token(input);
  │ src/lexer.rs:8  pub fn read_token(input: &str) -> Token {
  │ src/lexer.rs:31  read_token(rest)
  │ src/lexer.rs:52  let first = read_token("a b");
  │ src/lexer.rs:58  let empty = read_token("");
  │ … +1 line

● SAGE #1 [Agent]
  │ Compare the two parsers
  │ and list the differences.

  ● Read  src/parser.rs

The parser reads the token only once now.

● Finished in 2m 5s  2026-12-31 20:27:30 – 20:29:35
  │ 5f0c7a52-3c1e-4a77-9d0b-6a1f0a2b8c11
```

- The header has the name of the tool in bold and what the agent has asked for in cyan: the command, the pattern, the path or the task of a subagent. What does not fit continues below it in the same colour.
- The end of the turn shows how long it took, when it started and ended, and the id of the conversation. The end has a date only if it is on another day. In the [agent view](agent-view.md) each subagent ends with the same line without an id, or with `✗ Failed after …` if it failed.
- `wissetty conversation info <id>` and the preview in the list of `:conversations` start with the time when the conversation was created, when its last turn started and when it was saved last.
- An empty line stands above each header.
- Everything below a header stands behind `│`. Output keeps its own colours, and the agent gets it without this sign.
- A command that runs for 5 seconds or longer shows below its output how long it took, for example `✓ took 42s`. The time in which it waits for other commands does not count.
- `Search` shows how much it found and the first six hits, with the matches marked. A long line is cut around its first match. The agent gets the full result as before. If the agent asked only for the names of the files, there are no lines to show. While the search runs, the status line says `Searching` and goes on counting the time of the whole turn; the [agent view](agent-view.md) shows the time of the search itself.
- A [message that you write while the agent works](messages.md) has the sign `❯`, the name `You` in inverse colours and its text in bold: `❯ You · Queued` when you send it, `❯ You · Delivered` where the agent gets it.
- Each subagent has a number that shows who has started it: `MUSE #2` is the second subagent of the main agent, and `SAGE #2.1` is the first one that `MUSE #2` has started. The list of subagents in the [agent view](agent-view.md) has the same numbers. They start again with each turn.
- The calls of a subagent and the subagents that it starts are indented by its level. While several subagents run, each header also names its agent. When they run at the same time, a header can stand below another agent, so the number counts and not the place.
- Reasoning is always shown whole, below its own header.
- The task of a subagent stands below its header, shortened to three lines. Start Wissetty with `--verbose` to see everything.

| Sign | Meaning |
| --- | --- |
| `●` cyan | Reads or searches |
| `●` green | Changes a file |
| `●` magenta | Removes something or starts an agent |
| `●` blue | Runs a command |
| `●` white | Calls an MCP tool |
| `❯` | Your message to the agent |
| `✓` green | A long command that succeeded, with its time |
| `✗` red | Failed, with the exit code or the first line of the error |
| `⊘` yellow | Blocked by a [hook](../customization.md#run-your-own-commands-with-hooks), with the reason |

The header is printed before the call runs, so a failure or the time appears below the output and does not change the header. If something else was printed in between, it gets its own header.

With the [agent view](agent-view.md), the main output shows only the header and the task of each subagent, and its calls are in its view. The view uses the same layout, but it indents nothing below the agent and shows the whole task of the agent at the top. The task of an agent that this agent starts is always shortened there; its own view shows it whole. Without the agent view, commands of subagents can ask you for input as before.

The variable `NO_COLOR` turns the colours off; the signs stay. A long command then looks like its output.

## Limits

- A long line of output that the terminal wraps has `│` only on its first row.
- After you type an answer to a command, its next line can lack the `│`, because the terminal prints your `Enter` itself.
- A program that moves the cursor, such as a full-screen program, can overwrite the `│`.
- The first frame of a progress bar as wide as the terminal can leave one extra row.
- When several subagents run commands without the agent view, output can stand below the header of another one, and rests of the status line can stay behind it. This also happens without the tool layout.
- The header of a failed subagent has its name without the number. The list in the agent view shows which one failed.
- The output of `:` commands and of commands that you run yourself does not change.
- An editor that uses the [agent over ACP](acp.md) draws the calls itself, so the setting changes nothing there.

## Background

[Issue #423](https://github.com/aigentist/wissetty/issues/423).
