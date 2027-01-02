# Usage

## Choose a mode

| Mode | Start it with | Good for |
| --- | --- | --- |
| Interactive | `wissetty` | Longer work with many steps in one conversation |
| One-shot | `wissetty -p "…"` or a pipe | A single question, scripts |
| Shell | `: your question` at the shell prompt | Asking while you work in [ZSH](zsh.md), [Bash](bash.md) or [PowerShell](powershell.md) |

All three use the same settings and the same conversations, so you can start in one and continue in another.

Three agents are built in. `wissetty` is the default and does the work: it reads and changes files and runs commands. `sage` researches a codebase without changing it. `muse` writes a plan to the `plans/` directory. [Customization](customization.md#choose-an-agent) describes them in more detail.

Some things to ask:

- *Explain how authentication works in this repository.*
- *Add a dark mode switch to the settings page and test it.*
- *This test fails with the error below. Find the cause and fix it.*
- *Review the changes on this branch and point out risks.*
- *Design a database schema for a blog with comments and tags.*
- *Move the payment code to the new API and keep the tests passing.*
- *Resolve the merge conflicts in `src/api.rs`.*
- *Write a systemd unit for this service and explain each option.*

## Interactive TUI

```bash
wissetty
wissetty -C ~/work/api        # start in another directory
wissetty --agent sage         # start with another agent
wissetty --sandbox experiment # work in a separate Git worktree
```

Text you type is sent to the agent. Commands start with `/` or `:`, and `!` runs a shell command yourself, for example `!git status`.

To write to the agent while it works, turn on the experiment [messages while the agent works](experimental/messages.md), and [messages during commands](experimental/messages-during-commands.md) to write also while a command runs.

| Key | Action |
| --- | --- |
| Tab | Complete a command, or choose a file after `@` |
| Alt+Enter | Insert a new line. [Shift+Enter](#shiftenter-for-a-new-line) needs a setting of the terminal. |
| Alt+V | Attach the [image of the clipboard](experimental/paste-image.md) (experimental) |
| Ctrl+K | Clear the screen |
| Ctrl+C | Stop the current answer. At the prompt it does not close Wissetty. |
| Ctrl+D | Leave, like `/exit` |

| Command | Action |
| --- | --- |
| `/conversation-new`, `/new`, `/n` | Start a new conversation |
| `/conversation [id]`, `/c` | Open another conversation |
| `/conversation-tree`, `/ct` | Open a conversation started by a sub-agent |
| `/retry`, `/r` | Repeat the last request |
| `/conversation-compact`, `/compact` | Shorten the conversation to free context |
| `/conversation-rename <name>`, `/rename`, `/rn` | Name the current conversation |
| `/conversation-rename <id> <name>` | Name the given conversation. Without text after the command, choose one and edit its name. |
| `/conversation-delete [id]`, `/delete` | Delete a conversation after a question. This cannot be undone. |
| `/conversation-clone [id]`, `/clone` | Copy a conversation and continue in the copy |
| `/worktree [leave\|remove]` | Show, leave or remove the [worktree of the agent](experimental/agent-worktree.md) (experimental) |
| `/copy` | Copy the last answer to the clipboard, [also over SSH](zsh.md#copy-over-ssh) |
| `/conversation-dump [html]`, `/dump`, `/d` | Save the conversation as JSON or HTML in the current directory |
| `/edit`, `/ed` | Write the prompt in your editor |
| `/agent`, `/a` | Choose an agent |
| `/wissetty`, `/muse`, `/sage` | Switch to that agent; `/forge` and `/act` are aliases of `/wissetty`, `/plan` of `/muse` and `/ask` of `/sage` |
| `/model`, `/m`, `/config-model`, `/cm` | Choose the default model |
| `/reasoning-effort`, `/re`, `/config-reasoning-effort`, `/cre` | Choose how much the model reasons |
| `/config-commit-model`, `/ccm` | Choose the model for commit messages |
| `/config-suggest-model`, `/csm` | Choose the model for command suggestions |
| `/experiments` | Turn [experimental features](experimental/README.md#turn-an-experiment-on-or-off) on or off |
| `/restricted [on\|off]` | Turn [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules) on or off, for this session and the next ones |
| `/config`, `/env`, `/e` | Show the effective configuration |
| `/config-edit`, `/ce` | Open the configuration file in your editor |
| `/config-reload`, `/cr`, `/model-reset`, `/mr` | Shown for the shell plugins, where it ends the overrides of the session. In the interactive mode it changes nothing. |
| `/login`, `/provider`, `/provider-login` | Sign in to a provider |
| `/logout` | Sign out of a provider |
| `/tools`, `/t` | List the tools of the current agent. See [Tools](tools.md). |
| `/skill` | List skills |
| `/hooks` | List [hooks](customization.md#list-hooks) and whether they run |
| `/hooks-edit` | Open a file with [hooks](customization.md#edit-hooks) in your editor |
| `/permissions` | List the [permission rules](security-and-privacy.md#see-and-change-the-rules) of restricted mode |
| `/permissions-edit` | Open the file with the [permission rules](security-and-privacy.md#see-and-change-the-rules) in your editor |
| `/permissions-remove` | Choose a [permission rule](security-and-privacy.md#see-and-change-the-rules) and remove it |
| `/mcp`, `/mcp-show`, `/mcp-login`, `/mcp-logout`, `/mcp-reload`, `/mcp-edit`, `/mcp-toggle` | [Experimental](experimental/mcp-commands.md): manage your MCP servers |
| `/commit [max-diff]` | Commit with a generated message |
| `/commit-preview`, `/commit preview [max-diff]` | Generate the message and put the `git commit` command in the prompt |
| `/suggest`, `/s` | Turn a description into a shell command |
| `/info`, `/i` | Show the session and environment |
| `/usage` | Show token usage |
| `/update` | Show how to update |
| `/help` | List all commands with their short aliases |
| `/exit` | Leave |

Your [custom commands](customization.md#create-and-run-a-custom-command) are available by their name.

`--sandbox <name>` needs a Git repository. It creates a worktree and a branch with that name next to the repository, or uses them if they exist, and starts there. This keeps the agent's changes apart from your working copy. It does not restrict what the agent can access.

To keep the session where it is and give only the agent a worktree, try the experimental [worktree for the agent](experimental/agent-worktree.md).

### Shift+Enter for a new line

Alt+Enter inserts a new line without any setup. Many terminals, and tmux, pass Shift+Enter on as a plain Enter. Wissetty cannot tell the two apart then, so it sends the message. Let the terminal send Shift+Enter as Alt+Enter instead. In Kitty:

1. Add this line to `~/.config/kitty/kitty.conf`. When you work over SSH, use the file on the computer where the Kitty window is open, not on the server.

   ```
   map shift+enter send_text all \e\r
   ```

2. Press Ctrl+Shift+F5 in Kitty to load the file, or Ctrl+Cmd+, on macOS. You do not need to restart tmux or Wissetty.

Now both keys insert a new line, and Enter still sends the message.

- This also works inside tmux. The tmux option `extended-keys` does not help in Kitty and is not needed.
- It applies to every program in Kitty. A program with its own function for Shift+Enter gets Alt+Enter instead.
- To check it, run `cat` and press Shift+Enter. `^[` appears when Kitty has loaded the mapping, only an empty line when it has not. Leave with Ctrl+C.

### Open a file from the output

When the agent reads, creates, changes, removes or restores a file, the path in that line is an underlined link. Click it to open the file. Paths in the text of an answer are not links. Some terminals want a key held during the click, for example Ghostty Ctrl, or Cmd on macOS. In Kitty a click is enough, but hold Ctrl+Shift when a program such as tmux uses the mouse. The terminal and your system choose the program that opens the file.

- The terminal must support hyperlinks (OSC 8). Others show the path as plain text.
- There are no links on Windows, in redirected output, when colors are off, for example with `NO_COLOR`, and in the experimental [agent view](experimental/agent-view.md).
- tmux hides links from many terminals. If a click does nothing, add `set -as terminal-features ",*:hyperlinks"` to `~/.tmux.conf`, load it with `tmux source-file ~/.tmux.conf`, then detach from the session and attach again. Your sessions keep running. This needs tmux 3.4 or later.
- The link contains the name of the computer, so that a terminal can recognize a file on another one, for example over SSH. Some programs ignore this name and look for the same path on your computer.

## One-shot prompts and stdin

`-p` runs one prompt, prints the answer and exits:

```bash
wissetty -p "Summarise the last ten commits"
```

Text from a pipe becomes the prompt, or additional context if you also use `-p`:

```bash
echo "What does this project do?" | wissetty
cargo test 2>&1 | wissetty -p "Explain why these tests fail"
```

Wissetty reads the pipe until it is closed. If a script or tool starts `wissetty -p` with an input that stays open, add `</dev/null`. Except for `commit --preview`, subcommands such as `config path` do not wait for input.

To continue the same conversation, choose an ID yourself:

```bash
id=$(wissetty conversation new)
wissetty --conversation-id "$id" -p "Read the migration files"
wissetty --conversation-id "$id" -p "Now list the risky ones"
```

The output starts with the banner. For structured output in scripts, see [Machine-readable output](cli.md#machine-readable-output) and [JSONL processing](cli.md#jsonl-processing).

## Manage conversations

Conversations are saved automatically and belong to the directory in which they started. The lists show only those of the current directory, newest first.

```bash
wissetty conversation list
wissetty conversation resume <id>          # continue interactively
wissetty conversation show <id>            # print the last answer
wissetty conversation info <id>
wissetty conversation stats <id>           # tokens and cost
wissetty conversation rename <id> <name>
wissetty conversation clone <id>
wissetty conversation compact <id>
wissetty conversation dump <id> --html     # save as a file
wissetty conversation delete <id>          # cannot be undone
```

With an ID, `resume`, `show` and `dump` also work from another directory. Run `delete` in the directory the conversation belongs to.

Long conversations are compacted automatically: older messages are replaced by one summary of limited size when the limits in the [`[compact]` settings](configuration.md#compact-shorten-long-conversations) are reached. To also keep the reasons of decisions when you run `/compact`, try the experiment [Summary by the model](experimental/model-summary.md).

At its start, a conversation tells the agent which files the directory contains. This list stays the same in later prompts, also when you add or remove files, so that the provider can reuse its prompt cache and answers faster and cheaper. The agent still sees the current files with its tools. The list is read again only when the conversation continues in another directory.

A switch to an agent with other instructions or tools keeps the messages, but the provider cannot reuse its prompt cache for the next answer. Claude models from version 5.1 on also continue without their earlier thinking, as they do after a compaction.

## Status line

While the agent works, a line below the waiting animation shows what it uses, also with `:` prompts in the shell:

```text
⠹ Researching 1:12m · Ctrl+C to interrupt
  WISSETTY · anthropic/claude-opus-5-6 · ~/projects/app · main · ctx ~123.8k/1.0M · compact at 185.0k (67%) · 62 tok/s
```

- In kitty, Ghostty, WezTerm, foot and iTerm2 from version 3.5 on, a new line of the answer and the animation below it appear together as one picture, so that the animation does not flicker. This uses synchronized output of the terminal. It is not used inside tmux and screen, or in terminals that Wissetty does not recognise from `TERM`, `TERM_PROGRAM` or `LC_TERMINAL`, for example WezTerm over SSH.
- When the output goes through a pipe, such as in `wissetty -p "…" | tee answer.md`, the animation and this line are shown only until the first output, because they would mix with the text that the other program prints. On Windows this also applies when the output goes to a file.
- The parts are the agent, the provider and model, the directory, the Git branch, the tokens in the context out of the context window, the number of tokens at which the automatic compaction starts, and the generation speed.
- The agent, the used tokens and the speed are brighter than the rest. The used tokens turn yellow from 80% of the compaction limit, or of the context window when no limit is known, as for subagents.
- The percentage is the share of the compaction limit that is used, not of the context window. The limit comes from the [`[compact]` settings](configuration.md#compact-shorten-long-conversations). The line does not show limits for messages or turns.
- The tokens are those that the provider counted for the last answer. `~` marks a number that contains an estimate, for the messages after this answer. Before the first answer and directly after a compaction, or when the provider reports no usage, everything is estimated from the messages, without the tool definitions, and the number is too low.
- The numbers of the context change before each request to the model and after its answer.
- While subagents work, the line also shows their number and the largest of their contexts, for example `3 subagents · max ctx ~82.4k/1.0M`. Each subagent has its own context and is compacted on its own.
- `tok/s` is the number of tokens that the model generates per second: text, reasoning and the arguments of tool calls. The time to the first token and the time of tools do not count.
  - During an answer it is an estimate over the last 5 seconds, marked with `~` and updated about once per second. It counts characters, so it can be too low, above all for code and when the provider hides the reasoning.
  - After an answer it is exact: the tokens that the provider reported, divided by the time from the first to the last one. It stays until an agent generates again.
  - While several subagents generate, it is their sum and average, for example `~185 tok/s (~62 per agent)`. Agents that wait for a tool, their own subagents or the server do not count.
  - When it is not known, for example when an answer arrives in one piece, takes less than half a second or stalls, the last known speed stays, also when it is an estimate. Before the first known speed it is left out.
- At 100% the compaction runs before the next request. It can still wait, if it would free too little.
- In a narrow terminal parts are left out, first the directory, the branch, the model, the average per agent and the speed, last the subagents. Unknown values are left out too.

## Status in the terminal

Some terminals can show what the program in each tab or pane is doing. Wissetty tells them the state of its turn with the [Program Status Protocol](https://www.superlogical.com/rex/docs/1.0/build/program-status), so you see which session waits for you:

| State | Meaning |
| --- | --- |
| `working` | The agent works |
| `blocked` | It waits for a permission or for the answer to a question |
| `done` | The turn has ended |
| `error` | The turn has failed |
| `idle` | You have interrupted the turn |

When you close the interactive mode or the line for follow-up prompts, the state is removed. After `:` in the shell or `wissetty -p`, `done` or `error` stays.

- Kitty 0.50 and tmux 3.9 support it. Ghostty 1.4 accepts the states, but shows nothing yet. Kitty shows an icon in the tab title with `{tab.program_status}` in `tab_title_template`. tmux shows the state of each window with `#{pane_program_state}` in `window-status-format` and `window-status-current-format`.
- There is nothing to turn on. Wissetty asks the terminal before the first turn and sends nothing else if it does not answer. If you have already typed something by then, it asks before the next turn.
- It does not work on Windows, and not when the output goes through a pipe. Commands without a turn, such as `wissetty commit`, have no state.

## Attach files and images

Write `@[path]` in a prompt to include a file. Paths are relative to the current directory or absolute:

```text
Compare @[src/old.rs] with @[src/new.rs]
Explain @[src/main.rs:10:40]
What is wrong in this screenshot? @[docs/error.png]
Review @[app/[locale]/page.tsx]
```

- `@[file:10]` starts at line 10 and `@[file:10:40]` includes lines 10 to 40.
- A long text file is cut after `max_read_lines` lines (2000 by default).
- A directory adds the names of its entries, not their contents.
- PNG, JPEG, WebP and GIF files are sent as images, and PDF files as documents. Wissetty recognizes them by their content, or else by their extension. A model that is known to accept only text gets a short note instead.
- Other image types, such as BMP or TIFF, are an error. Convert the file first. An SVG file is attached as text.
- A PNG, JPEG or WebP above 256 KiB (`max_image_size_bytes`) is made smaller before it is sent, and a line shows the old and the new size. Your file does not change. The model gets a JPEG with the same proportions, so transparent parts are white and an animated WebP is only its first picture. If small text becomes hard to read, attach the important part of the image or raise the [limit](configuration.md#limits-for-files-search-and-commands). An image that cannot be made small enough, for example a damaged one or one with a side of more than 20000 pixels, is an error and the prompt is not sent.
- An attached GIF is never made smaller. Claude sees only the first picture of an animated GIF. OpenAI accepts only GIFs without animation.
- A PDF can have up to 4,500,000 bytes. A higher [`max_image_size_bytes`](configuration.md#limits-for-files-search-and-commands) raises this limit. Providers have limits of their own, for example for the number of pages, and show their own error.
- A PDF is sent again with the later requests of the conversation, sometimes even after it was compacted, and can use many tokens. For a large document, attach only the pages that you need as a separate file.
- To attach a screenshot without saving it first, turn on the experiment [images from the clipboard](experimental/paste-image.md).
- Other binary files, such as Word documents, cannot be attached.
- If a path does not exist, the prompt is not sent and the error names every missing path. Correct the paths and send it again.
- If you paste or drop the absolute path of an existing file into a prompt, Wissetty adds the `@[…]` for you, except in PowerShell. A pasted text of several lines or more than 512 bytes, such as a log, stays as it is, so its paths are not attached. A [longer text](#paste-long-texts) appears as a placeholder.

You do not have to attach everything. The agent can search and read files on its own.

## Paste long texts

In the interactive mode, a pasted text of more than 10 lines or more than 1000 characters appears as a placeholder, such as `[Pasted text #1, 120 lines]`. Spaces and empty lines at its start and end do not count. The agent gets the complete text at its place. Shorter texts stay visible. [ZSH](zsh.md#paste-long-texts) and [Bash](bash.md#prompt-with-) do the same on lines starting with `:`. PowerShell, Windows consoles and the input for messages while the agent works show every text as it is.

In the interactive mode:

- Several pastes in one prompt get different numbers. You can write text before, between and after them.
- To leave a pasted text out, delete its placeholder. If you change only a part of it, the agent gets the changed placeholder and no pasted text. A placeholder that you type yourself stays normal text.
- A prompt that starts with a placeholder is always a message, also if the pasted text starts with `!`, `/` or `:`.
- `/edit` with a placeholder opens the editor with the complete text, without the spaces and empty lines at its start and end.
- The history contains the complete text, so a recalled prompt shows it instead of the placeholder.

Known limits:

- **A recalled text can run as a command.** After a restart, or if you change it, a text from the history or from `/edit` is like typed text. If it starts with `!`, Wissetty runs it as a shell command, and `/` or `:` can start a Wissetty command. Write a word before such a text. Spaces and empty lines at its start and end are removed, and paths of existing files in it can be attached, which stops the prompt if a file cannot be attached, such as a Word document.
- If you recall a `/edit` line with a long text, the editor opens it without its line breaks. If the text starts with `-`, the line can be sent as a message instead.
- `@[path]` in a pasted text attaches the file.
- Escape sequences in a pasted text, such as colors, are removed, but parts of them can stay. After an escape character, digits can be lost too. Some other control characters are changed or act as keys, such as Ctrl+C.
- A copy of a visible placeholder that you paste into the same prompt stands for the pasted text too.

## Undo file changes

Ask the agent to undo its last change to a file. A changed or deleted file gets its earlier content back, and a file that the agent created is removed. Each further undo goes one change back. Changes made by shell commands cannot be undone this way.

## Work with Git

```bash
wissetty commit --preview               # only print the message
wissetty commit                         # create the commit
wissetty commit "mention the API change" # add your own hint
```

If files are staged, only those are committed. Otherwise all changes to tracked files are committed, as with `git commit -a`. The diff, the branch name and the last commit subjects are sent to the model. Diffs above 100,000 bytes are cut; change this with `--max-diff`.

The commit keeps you as the author. The committer is set to `Wissetty <noreply@wissetty.dev>`; set `use_forge_committer = false` in the [configuration](configuration.md) to stay the committer too.
