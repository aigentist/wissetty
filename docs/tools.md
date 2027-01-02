# Tools

The agent works with a set of built-in tools. It decides which tool to use for your task, so you normally do not name one yourself. You name tools in two places:

- the [`tools`](customization.md#define-an-agent) field of your own agents
- the `mcp` rules of `permissions.yaml` in [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules)

To see which tools an agent has, run `/tools` in the session (see [Usage](usage.md#interactive-tui)), or `wissetty list tool <agent>` in the shell (see [Command-line reference](cli.md#lists-and-information)).

## Built-in tools

| Tool | What it does | Checked against |
| --- | --- | --- |
| `read` | Reads a file, shows images and PDFs to the model unless it is known to accept only text | `read` |
| `fs_search` | Searches file contents with ripgrep | `read` |
| `write` | Creates a file or completely replaces one | `write` |
| `patch` | Replaces text in an existing file | `write` |
| `multi_patch` | Applies several replacements to one file | `write` |
| `remove` | Deletes a file | `write` |
| `undo` | Reverts the most recent change to a file | — |
| `shell` | Runs a shell command | `command` |
| `fetch` | Reads a web page | `url` |
| `followup` | Asks you a question with options | — |
| `ask_user` | [Experimental](experimental/questions.md): asks you a question and continues with the answer | — |
| `worktree` | [Experimental](experimental/agent-worktree.md): creates a git worktree for the agent, or removes it | `command`, as `git worktree …` |
| `skill` | Loads the instructions of a [skill](customization.md#create-a-skill) | — |
| `plan` | Writes a plan into `plans/` | — |
| `todo_write`, `todo_read` | Keeps the task list of the session | — |
| `task` | Delegates work to another [agent](customization.md#define-an-agent) | — |

The last column is the [rule pattern](security-and-privacy.md#restricted-mode-and-permission-rules) that decides whether Wissetty asks you first in restricted mode. "—" means the rules do not cover the tool. In the data directory, `undo` and `plan` are [checked anyway](security-and-privacy.md#files-of-wissetty).

The tools work within limits that you can change in the [configuration](configuration.md):

| Limit | Setting | Default |
| --- | --- | --- |
| Lines a `read` returns | `max_read_lines` | 2000 |
| Characters per line | `max_line_chars` | 2000 |
| Largest image | `max_image_size_bytes` | 262144 (256 KiB) |
| Largest PDF | `max_image_size_bytes`, if it is higher than the default | 4500000 |
| Lines of one `fs_search` result | `max_search_lines` | 1000 |
| Bytes of one `fs_search` result | `max_search_result_bytes` | 10240 (10 KiB) |
| Lines of `shell` output, first and last | `max_stdout_prefix_lines`, `max_stdout_suffix_lines` | 100 |
| Characters per `shell` output line | `max_stdout_line_chars` | 500 |
| Characters of a page from `fetch` | `max_fetch_chars` | 50000 |
| Seconds one tool call may take, except `task`, `ask_user` and `worktree` | `tool_timeout_secs` | 300 |

## Files

### read

Reads a file and returns it with line numbers. Parameters:

- `file_path`, an absolute path, required
- `range`, optional, with `start_line` and `end_line`, 1-based and inclusive, for partial reads
- `show_line_numbers`, optional, prefixes each line with its number, on by default

Without `range` the tool returns the first 2000 lines (`max_read_lines`), and a range wider than that is clamped to it. Lines longer than 2000 characters are cut. Text files have to be UTF-8.

A `read` with a range loads only the requested lines and streams the rest to count them and to checksum the file, so text files of any size can be read this way. A full read keeps a file above the 100 MiB `max_file_size_bytes` in memory, while a range does not.

PNG, JPEG, WebP and GIF files are sent to the model as images and PDFs as documents, unless the model is known to accept only text. For a subagent with a `model` of its own, that model decides, not the one of the main agent. An SVG is read as text, other image types are an error. A PNG, JPEG or WebP larger than 256 KiB is made smaller before it is sent, and a line shows both sizes. A GIF larger than 256 KiB or a PDF larger than 4,500,000 bytes is an error; raise `max_image_size_bytes` to pass it. An image above 100 MiB (`max_file_size_bytes`), or above `max_image_size_bytes` if that is higher, is refused too. [Attach files and images](usage.md#attach-files-and-images) describes the details and the limits of the providers. The tool reads files only, not directories; list a directory with the `shell` tool. [Undo file changes](usage.md#undo-file-changes) explains how to revert what the agent has changed.

Many local servers, such as vLLM, do not say whether a model accepts images. `wissetty list model` then shows `[empty]` in the column for images, and the tool sends them. If the server rejects the image, every later request of the conversation fails too. Declare the model as text-only with `input_modalities = ["text"]` in the [model list of the provider](providers.md#configure-custom-endpoints), and start a new conversation if the error stays.

### write

Creates a file with the given content, or completely replaces an existing one. Missing parent directories are created. Parameters: `file_path`, an absolute path, `content`, and `overwrite`. Without `overwrite = true` the tool refuses to replace an existing file and returns its content. To change only part of a file, use `patch`.

### patch

Replaces text in an existing file. Parameters: `file_path`, `old_string`, `new_string`, and `replace_all`, `false` by default. `old_string` has to match the file exactly once; the agent otherwise adds surrounding lines to pin the match down, or sets `replace_all` to replace every occurrence. The agent has to have read the file in the same conversation first.

### multi_patch

Applies several replacements to one file in a single call. Parameters: `file_path` and `edits`, a list of `{old_string, new_string, replace_all}`. The edits run in order. If one of them does not apply, none is applied.

### remove

Deletes the file at `path`, an absolute path.

### undo

Reverts the most recent change to the file at `path`: a create, a modify or a delete.

## Search

### fs_search

Searches file contents with ripgrep. Parameters:

- `pattern`, a ripgrep regular expression, required. Literal braces need escaping: use `interface\{\}` to find `interface{}` in Go code.
- `path`, a file or directory to search, by default the directory of the session, which is the current one or that of `-C` or `--sandbox`
- `glob`, a filter with the syntax of `rg --glob`, such as `*.js`, `*.{ts,tsx}` or `src/**/*.rs`. With `!` it excludes, such as `!*.test.js` or `!vendor`. A glob with a slash is relative to the searched `path`. It never brings back ignored files or `.git`, and it does not apply when `path` is a file
- `type`, a file type such as `js`, `py` or `rust`. A file that matches `glob` is searched whatever its type
- `-i` for a case-insensitive search, `-n` for line numbers, `-B`, `-A` and `-C` for context lines; the last four need `output_mode = "content"`
- `output_mode`: `files_with_matches`, the default, shows file paths only; `content` shows matching lines; `count` shows match counts per file
- `head_limit` and `offset` to page through the results. They count files, or matching lines with `output_mode = "content"`; a matching line and its context lines count as one
- `multiline` lets a pattern span lines, and `.` match a line break. Without it, `\n` in a pattern is an error

Hidden files, such as those in `.github`, are searched. `.git` and files excluded by ignore rules, such as `.gitignore` and `.ignore`, are left out, unless `path` names them. When nothing matches, the result says so.

The results are sorted by path. Files that cannot be read are skipped, and the result contains their number as `unreadable_files`.

Binary files of a directory are skipped. As in `rg`, a file is binary when it contains a zero byte; if that byte comes late in a large file, matches before it can still be in the result. A file named in `path` is skipped only when its start or its extension shows that it is binary.

The result is capped at 1000 files or matching lines (`max_search_lines`) and 10 KiB (`max_search_result_bytes`). It contains the total number as `total_lines` and the returned range as `display_lines`, so the agent can read on with `offset` or narrow the search.

A line of more than 500 characters is cut around its first match, and the result says how many characters are missing on each side.

## Shell

### shell

Runs a command. Parameters:

- `command`, required
- `cwd`, the working directory. This is set instead of putting `cd` in the command.
- `env`, names of environment variables to pass to the command
- `keep_ansi`, `false` by default strips ANSI escape codes from the output
- `description`, a short description of what the command does

A command stops after 300 seconds (`tool_timeout_secs`), together with the programs that it started and that still belong to it. A program whose parent has already ended, such as a daemon, and programs of another user, such as those of `sudo`, keep running. So do programs that a command leaves in the background with `&` when it ends before the limit. When it first has to wait for another command, for example of a parallel subagent, the time counts only from its own start. The output is shortened to the first and last 100 lines, and each line to 500 characters; the path of a temporary file with the complete output is part of the result. Of more than 10 MiB on stdout or stderr, only the first and last 5 MiB are kept. The command runs in your shell, `$SHELL`, otherwise `/bin/sh` (see [Getting started](getting-started.md#requirements)).

Wissetty asks common programs for colored output with `CLICOLOR_FORCE`, `FORCE_COLOR`, `JAVA_OPTS`, `SBT_OPTS`, `GIT_CONFIG_PARAMETERS` and `GREP_OPTIONS`. It sets only those that you have not set yourself, and none of them when `NO_COLOR` is set. This also applies to commands that you run with `!`.

## Web

### fetch

Reads a page over HTTP or HTTPS. Parameters: `url`, and `raw`. By default HTML is converted to readable markdown; `raw = true` returns the original content.

Text responses such as HTML, JSON and XML work. Binary files, for example archives and images, are rejected; the agent downloads them with `curl` in the `shell` tool. Pages above 10 MiB are rejected. A page above 50000 characters (`max_fetch_chars`) returns its beginning and stores the whole content in a temporary file, whose path is part of the result.

Before it fetches, the tool reads the `robots.txt` of the site, at most the first 500 KiB. In [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules) the address is checked, and redirects are followed only within the same scheme, host and port.

## Interaction and planning

### followup

Pauses the work and asks you a question. Parameters: `question`, up to five options `option1` to `option5`, and `multiple` to allow more than one choice, one by default. The agent uses it when a task is ambiguous and the answer changes what it does.

### ask_user

Asks you a question and continues with the answer in the same turn. This tool is [experimental](experimental/questions.md) and exists only with `ask_user = true`. Parameters: `question`, `options`, a list of `{label, description}`, `first_is_recommended` to mark the first option, and `multiple` to allow more than one choice. You can always type your own answer.

### worktree

Creates a git worktree with a new branch next to the repository and lets the agent work there, or removes it. This tool is [experimental](experimental/agent-worktree.md) and exists only with `agent_worktree = true`. Parameters: `action`, `create` or `remove`; `branch`, the name of the new branch; and `base`, the commit to start from, the current one by default. In restricted mode it is checked as the command `git worktree add -b <branch> <base>` or `git worktree remove`.

### skill

Loads the instructions and files of a [skill](customization.md#create-a-skill) into the conversation. Parameter: `name`, the name of an available skill.

### plan

Writes an implementation plan as markdown into `plans/`. Parameters: `plan_name`, ASCII letters, digits, `-` and `_`, starting with a letter or digit; `version`, `v` and a number, for example `v1`; and `content`, the complete plan. The file is `plans/<today>-<name>-<version>.md`. [CONTRIBUTING.md](../CONTRIBUTING.md) explains how plans are used.

### todo_write and todo_read

Keeps the task list of the session. `todo_write` takes `todos`, a list of `{content, status}`. The text of `content` identifies the item: the same text updates an item, a new text adds one, and `status = "cancelled"` removes it. The statuses are `pending`, `in_progress`, `completed` and `cancelled`. `todo_read` returns the current list.

## Delegation

### task

Hands work to another agent, which runs in its own context and returns its result. Parameters: `tasks`, a list of task descriptions that run in parallel, `agent_id`, the agent to use, and `session_id` to continue a previous session of that agent.

The result of each task ends with the `session_id` of the agent that did it. With this ID the calling agent can send a follow-up question or a correction to an agent that already knows the topic, instead of starting a new one. This also works in your next prompts of the same conversation, after a [compaction](usage.md#manage-conversations) and for agents that were started by other agents: each agent continues the ones it started itself. An agent can continue a session only with the `agent_id` that it was started with. Sessions from versions before 1.4.0 have no such limit, and you can continue any session yourself with any agent. A session works on one task at a time. A second task for it, or an ID in a wrong format, gives the calling agent an error. An agent that failed or was interrupted does not give its ID.

When some of the tasks fail, the agent still gets the results of the others, and for each failed task an error with its cause. It can then repeat only the failed ones. Wissetty does not repeat them itself.

Which agents an agent can call is decided by its `tools` field: the [ID of another agent](customization.md#define-an-agent) listed there becomes a tool, which takes `tasks` and `session_id` like `task`. The field [`agents`](customization.md#limit-the-skills-and-agents) limits both ways to certain agents. The built-in `wissetty` agent receives `task` when [`subagents = true`](configuration.md#agent-behaviour) in the configuration.

An agent that was called can call others, at most 3 levels below the main agent. A call beyond that gives the calling agent an error.

With the experimental [forks](experimental/forks.md), `task` can also start agents that know the conversation so far. A fork counts as a level too.

### Tools of MCP servers

The tools of [MCP servers](mcp.md) join the built-in ones. Their names are `mcp_<server>_tool_<tool>`, in lower case with `_` in place of every other character. In `tools`, `mcp_*` gives an agent the tools of every server, and a name with a wildcard only those of one server. In restricted mode they are checked against the `mcp` rules.

## Old names

Agent files from ForgeCode and earlier versions of Wissetty still work with these names:

- `search` means `fs_search`
- capitalized `Read`, `Write` and `Task` mean `read`, `write` and `task`
- the agent ID `forge` means `wissetty`

New agent files should use the current names.
