# Configuration

Wissetty works without a configuration file. This page lists what you can change.

## Find your configuration

```bash
wissetty config path   # print the path of the configuration file
wissetty config list   # print the effective settings
```

The configuration file is `.wissetty.toml` in the data directory. Wissetty uses the first match as the data directory:

1. the directory in `WISSETTY_CONFIG`, then the one in `FORGE_CONFIG`
2. `~/.wissetty`, if it exists
3. `~/forge` or `~/.forge` of an existing ForgeCode installation
4. `~/.wissetty`, which is then created

If only a `.forge.toml` exists there, that file is used. To give Wissetty its own copy of ForgeCode data, see [Moving from ForgeCode](moving-from-forgecode.md).

Open the file with `/config-edit` in the interactive mode or `:config-edit` in ZSH, Bash or PowerShell.

## Defaults and precedence

A later source wins over an earlier one:

1. a `.config.json` of an old ForgeCode version in the data directory
2. built-in defaults, in [`crates/forge_config/.wissetty.toml`](../crates/forge_config/.wissetty.toml)
3. the configuration file
4. `FORGE_*` environment variables
5. `WISSETTY_*` environment variables

An [agent definition](customization.md#define-an-agent) can set its own model and limits. There is no configuration file per project.

`wissetty config set` changes the model, the reasoning effort and the models for commits and suggestions, and `wissetty experiments` turns [experiments](experimental/README.md) on or off. `wissetty restricted` switches [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules). All of them write all settings to the file, including those you never changed, so later changes to the built-in defaults do not reach you. To avoid that, edit the file by hand and keep only your own values.

## TOML and schema

```toml
max_requests_per_turn = 50
tool_timeout_secs = 600

[session]
provider_id = "anthropic"
model_id = "<model-id>"

[reasoning]
effort = "high"

[retry]
max_attempts = 5
```

[`wissetty.schema.json`](../wissetty.schema.json) describes every key and its type. Editors with TOML schema support can use it for completion. An invalid value stops Wissetty at the start with an error. An unknown key, for example a misspelled one, is ignored without a message.

### Models and output

| Key | Default | Meaning |
| --- | --- | --- |
| `session.provider_id`, `session.model_id` | none | Default provider and model |
| `commit.provider_id`, `commit.model_id` | default model | Model for commit messages |
| `suggest.provider_id`, `suggest.model_id` | default model | Model for command suggestions |
| `reasoning.enabled` | `true` | Ask the model to reason |
| `reasoning.effort` | `"medium"` | `none`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max` |
| `reasoning.max_tokens` | none | Token limit for reasoning, above 1024 |
| `reasoning.exclude` | none | Reason, but do not return the reasoning |
| `temperature` | model default | 0 to 2 |
| `top_p`, `top_k` | `0.8`, `30` | Sampling |
| `max_tokens` | `20480` | Longest answer in tokens |
| `tool_supported` | `true` | Set to `false` for models without tool calls |
| `merge_system_messages` | `false` | Send one system message, for servers that accept only one |
| `[[providers]]` | none | [Custom providers](providers.md#configure-custom-endpoints) |

### Agent behaviour

| Key | Default | Meaning |
| --- | --- | --- |
| `restricted` | `false` | Check tools against [permission rules](security-and-privacy.md#restricted-mode-and-permission-rules). The first setup asks for it |
| `max_requests_per_turn` | `100` | Model requests per prompt before Wissetty asks whether to continue |
| `max_tool_failure_per_turn` | `3` | Failed tool calls per prompt before Wissetty asks whether to continue |
| `tool_timeout_secs` | `300` | Time limit for a tool call, including shell commands, except `task`, `ask_user` and `worktree`. A shell command that waits for another one [does not use up its limit](tools.md#shell) |
| `subagents` | `true` | Let the agent delegate work to other agents |
| `research_subagent` | `false` | Suggest `sage` to the model for delegated work. An agent that names `sage` in its field [`agents`](customization.md#limit-the-skills-and-agents) gets the suggestion also with `false` |
| `fork_subagent` | `false` | [Experimental](experimental/README.md): let the agent start [forks](experimental/forks.md), subagents that know the conversation so far |
| `ask_user` | `false` | [Experimental](experimental/README.md): let the agent [ask you a question](experimental/questions.md) during its work and continue with the answer |
| `message_while_working` | `false` | [Experimental](experimental/README.md): [write to the agent](experimental/messages.md) while it works |
| `message_during_command` | `false` | [Experimental](experimental/README.md): [write to the agent](experimental/messages-during-commands.md) also while a command runs; needs `message_while_working` |
| `mcp_commands` | `false` | [Experimental](experimental/README.md): [commands for your MCP servers](experimental/mcp-commands.md) such as `:mcp` and `:mcp-login` |
| `agent_worktree` | `false` | [Experimental](experimental/README.md): let the agent work in [its own git worktree](experimental/agent-worktree.md) when you ask for it |
| `inline_images` | `false` | [Experimental](experimental/README.md): show the [images of the conversation](experimental/images.md) in Kitty and Ghostty |
| `agent_view` | `false` | [Experimental](experimental/README.md): a row and a [live view](experimental/agent-view.md) for each subagent |
| `acp` | `false` | [Experimental](experimental/README.md): use Wissetty [in the chat of an editor](experimental/acp.md) with `wissetty acp` |
| `tool_layout` | `false` | [Experimental](experimental/README.md): [clear headers](experimental/tool-layout.md) for tools and agents, with their output below |
| `paste_image` | `false` | [Experimental](experimental/README.md): Alt+V attaches the [image of the clipboard](experimental/paste-image.md) |
| `follow_up` | `false` | [Experimental](experimental/README.md): [write the next prompt](experimental/follow-up.md) below the answer of a `:.` prompt |
| `verify_todos` | `true` | Remind the agent of open items on its task list before it finishes |
| `disable_hooks` | `false` | Do not run any [hooks](customization.md#run-your-own-commands-with-hooks) |
| `use_forge_committer` | `true` | Set Wissetty as the committer in `wissetty commit` |
| `max_commit_count` | `20` | Recent commit subjects sent for a commit message |

### Limits for files, search and commands

| Key | Default | Meaning |
| --- | --- | --- |
| `max_read_lines` | `2000` | Lines read from a file at once |
| `max_line_chars` | `2000` | Characters per line when reading |
| `max_file_size_bytes` | `104857600` | Largest file that is read fully; a `read` with a range is not limited by it |
| `max_image_size_bytes` | `262144` | Largest image that is sent to the model. A larger PNG, JPEG or WebP is [made smaller](usage.md#attach-files-and-images), a larger GIF is an error of `read`. PDFs can have 4,500,000 bytes, or this value if it is higher |
| `max_file_read_batch_size` | `50` | Files read in one batch |
| `max_parallel_file_reads` | `64` | Files read at the same time |
| `max_search_lines` | `1000` | Lines returned by a search |
| `max_search_result_bytes` | `10240` | Bytes returned by a search |
| `max_fetch_chars` | `50000` | Characters returned from a web page, which can have at most 10 MiB, and from each text of an [MCP tool](mcp.md#what-the-agent-gets-from-a-tool) |
| `max_stdout_prefix_lines`, `max_stdout_suffix_lines` | `100`, `100` | Lines kept from the start and end of command output. Of an output above 10 MiB, only the first and last 5 MiB are available, also in the temporary file with the full text |
| `max_stdout_line_chars` | `500` | Characters per line of command output. If lines are left out or cut, the full text is saved to a temporary file for the agent |
| `max_extensions` | `15` | File types listed in the project overview |

### Conversations and display

| Key | Default | Meaning |
| --- | --- | --- |
| `max_conversations` | `100` | Conversations shown in lists |
| `auto_dump` | none | Save the conversation after each answer as `"json"` or `"html"` |
| `auto_open_dump` | `false` | Open an exported conversation |
| `custom_history_path` | data directory | File for the prompt history |
| `notifications` | `true` | [Notify you](#notifications) when a longer turn ends or a question waits |
| `currency_symbol`, `currency_conversion_rate` | `"$"`, `1.0` | Cost display in the shell prompt |
| `model_cache_ttl_secs` | `604800` | How long a remembered model list may be used |
| `debug_requests` | none | Append every model request to this file. It contains your prompts and code. |

#### Notifications

Wissetty gives one signal for each of these events:

- A turn that took at least 10 seconds has finished or failed.
- A permission question, a question of the agent or the question whether to continue waits for your answer.

There is no signal for a turn that you stop with Ctrl+C, and none when the output does not go to a terminal. The text only names the event, for example `Wissetty: finished`.

| Terminal | Signal |
| --- | --- |
| Kitty (`TERM=xterm-kitty`) | Desktop notification, if the window does not have the focus |
| Ghostty (`TERM=xterm-ghostty`) | Desktop notification |
| Others | Bell. The settings of the terminal decide whether you hear or see it |

In tmux, notifications need this line in `~/.tmux.conf`:

```
set -g allow-passthrough on
```

It lets every program in a visible pane send any control sequence to the terminal. Without it, in a pane that is not visible, or when the session is open in another terminal than Kitty or Ghostty or in both of them, Wissetty rings the bell, and the bell settings of tmux apply.

`notifications = false` turns all signals off.

### `[compact]`: shorten long conversations

Wissetty builds the summary itself from the messages and tool calls, without another model request. With the experiment [Summary by the model](experimental/model-summary.md), `/compact` also asks the model.

| Key | Default | Meaning |
| --- | --- | --- |
| `token_threshold` | `100000` | Compact when the conversation reaches this number of tokens |
| `token_threshold_percentage` | none | The same as a share of the model's context, 0 to 1. The lower limit applies. |
| `message_threshold` | `200` | Compact when the conversation reaches this number of messages |
| `turn_threshold` | none | Compact when the conversation reaches this number of user messages. The summary counts as a user message. |
| `retention_window` | `6` | Number of recent messages that are never summarised |
| `eviction_window` | `0.5` | Usual share of the context that an automatic compaction summarises, 0 to 1. It summarises more if the context would stay above `token_threshold`. It is measured in tokens from the first answer of the agent on, so the system prompt, the first prompt and an earlier summary do not count. `0` turns automatic compaction off. |
| `on_turn_end` | `false` | Compact at every new prompt |

- A conversation has one summary. Each compaction continues it and keeps it below a quarter of `token_threshold`, or below 25,000 tokens without this limit. Both numbers are estimates.
- When the summary gets too long, the oldest entries of these groups are left out, in this order: reads, searches and replaced file changes; successful commands and other tools; texts of the agent; failed calls; your messages and your answers to questions of the agent. The last change of each file, the current task list and the last three texts of the agent stay longest. Your first prompt is never summarised.
- In the summary, a message or answer of yours above 2,000 characters loses its middle and a command is cut to 200 characters.
- With a `token_threshold` of a few thousand tokens or less, the summary has room for only a few entries.
- For `token_threshold`, the tokens that the provider counted for the last answer apply, with the system prompt and the tool definitions, plus an estimate of the newer messages. Without a count of the provider, all messages are estimated.
- The limits are checked before each request to the model, when the results of the last tool calls are already part of the conversation.
- An automatic compaction summarises the share of `eviction_window`. If the context would still not be below `token_threshold`, it summarises more old messages, until it is or until only protected messages are left: those of `retention_window` and those that the model has not answered yet, such as new tool results or an attached file. `/compact` protects the same messages and summarises the older ones.
- When a compaction summarises something, it also removes attached text files that the model has already answered, even within `retention_window`.
- A tool call always stays together with its results, so a few more messages can be kept.
- When a limit is reached, Wissetty compacts only if this lowers the number of tokens, messages or turns by at least a tenth of that limit. Otherwise it waits until the conversation has grown, so that a compaction does not follow after every answer.
- The conversation can still grow beyond `token_threshold`: with a very large `retention_window`, system prompt or first prompt, or when the results of one step are very large. New messages are only estimated until the next answer, so a request can also be somewhat larger than the limit.
- The token reduction that `/compact` reports is an estimate for the messages only. Each request also contains the tool definitions, which stay the same, so the whole request shrinks by a smaller share.
- An [agent](customization.md) can set its own values under `compact`. Values that it does not set come from here.

### `[retry]`: repeat failed requests

| Key | Default | Meaning |
| --- | --- | --- |
| `max_attempts` | `8` | Number of attempts |
| `initial_backoff_ms` | `200` | First wait |
| `min_delay_ms` | `1000` | Shortest wait |
| `max_delay_secs` | none | Longest wait |
| `backoff_factor` | `2` | How much longer each wait is |
| `status_codes` | 408, 429, 500, 502, 503, 504, 520, 522, 524, 529 | HTTP status codes that are repeated |
| `suppress_errors` | `false` | Do not show the failed attempts |

### `[http]`: network connections

These settings apply to requests to model providers, to signing in with OAuth and to web pages read by the `fetch` tool. They do not apply to Amazon Bedrock, to signing in with an AWS profile or Google credentials, or to MCP servers. Signing in never follows redirects, whatever `max_redirects` says.

| Key | Default | Meaning |
| --- | --- | --- |
| `connect_timeout_secs` | `30` | Time to connect |
| `read_timeout_secs` | `900` | Time without data |
| `pool_idle_timeout_secs`, `pool_max_idle_per_host` | `90`, `5` | Reuse of connections |
| `max_redirects` | `10` | Redirects to follow. The `fetch` tool follows them only [within the same site](security-and-privacy.md#restricted-mode-and-permission-rules). |
| `keep_alive_interval_secs`, `keep_alive_timeout_secs`, `keep_alive_while_idle` | `60`, `10`, `true` | HTTP/2 keep-alive |
| `adaptive_window` | `true` | HTTP/2 flow control |
| `hickory` | `false` | Use the built-in DNS resolver instead of the system's |
| `tls_backend` | `"default"` | `"default"` or `"rustls"` |
| `min_tls_version`, `max_tls_version` | none | `"1.0"` to `"1.3"` |
| `root_cert_paths` | none | Additional certificate files, for example of a company proxy. A file holds one or more certificates as PEM text, or one in the binary DER format |
| `accept_invalid_certs` | `false` | Accept any certificate |

> **Warning:** `accept_invalid_certs = true` lets anyone on the network path read your prompts, API keys and sign-in tokens, and change the web pages the agent reads. Add your certificate to `root_cert_paths` instead.

## Environment variables and `.env`

Every key above can be set by a variable: `WISSETTY_` and the key in capitals, with two underscores between levels.

```bash
export WISSETTY_TOOL_TIMEOUT_SECS=600
export WISSETTY_SESSION__PROVIDER_ID=anthropic
export WISSETTY_RETRY__MAX_ATTEMPTS=5
export WISSETTY_HTTP__ROOT_CERT_PATHS=/etc/ssl/company.pem,/etc/ssl/other.pem
```

`retry.status_codes` and `http.root_cert_paths` take a list separated by commas. An entry of `[[providers]]` needs its number, starting at 0: `WISSETTY_PROVIDERS[0]__URL`. Shells do not accept such a name in `export`; use `env 'WISSETTY_PROVIDERS[0]__URL=…' wissetty` or, better, the configuration file.

These settings exist only as variables:

| Variable | Default | Meaning |
| --- | --- | --- |
| `WISSETTY_CONFIG` | see above | Data directory |
| `WISSETTY_EDITOR` | `$EDITOR`, then `nano`, on Windows `notepad.exe` | Editor for prompts, the configuration file, hooks, permission rules and, as an [experiment](experimental/mcp-commands.md), MCP servers |
| `WISSETTY_BANNER` | Wissetty logo | Text shown instead of the logo at the start |
| `WISSETTY_LOG` | `forge=info` | [Log level](troubleshooting.md#collect-and-redact-logs), for example `forge=debug` |
| `NERD_FONT`, `USE_NERD_FONT` | on | `1` or `true` shows icons in the shell prompt, any other value such as `0` hides them. An empty value counts as not set. `NERD_FONT` has priority. |
| `SHELL` | `/bin/sh` | Shell that runs the agent's commands. On Windows it is `COMSPEC`. |

The variables of the shell plugins are described in [ZSH integration](zsh.md#terminal-context), and `WISSETTY_PROMPT_LAYOUT` in [Status in your own prompt](prompt.md). The names from ForgeCode that start with `FORGE_` still work; `WISSETTY_` wins if both are set. The shell plugins use `FORGE_BIN` only if the name of the file starts with `wissetty`.

Wissetty also reads `.env` files, in the current directory and in all directories above it. The closest file wins, and variables that are already set are not changed.

A `.env` file can come with a project you did not write, so some variables in it are ignored. Wissetty names them when it starts. Set them in your shell if you need them:

- variables that make other programs run code, such as `PATH`, `BASH_ENV`, `ZDOTDIR`, `LD_*`, `DYLD_*`, `NODE_OPTIONS`, `EDITOR`, `GIT_SSH_COMMAND` and `GIT_CONFIG*`, and the `XDG_*` directories
- proxy addresses: `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`
- certificates that other programs trust, such as `NODE_EXTRA_CA_CERTS`, `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE` and `GIT_SSL_*`
- options of package managers, such as the registry: `npm_config_*`, `YARN_*`, `BUN_CONFIG_*`, `PIP_*`, `UV_*`, `CARGO_*`, `GOPROXY`, `GOSUMDB` and `GOFLAGS`
- `WISSETTY_DEBUG_REQUESTS` and `WISSETTY_CUSTOM_HISTORY_PATH`, also with the `FORGE_` prefix, because they choose a file that is written to
- `WISSETTY_CONFIG`, `WISSETTY_EDITOR`, `WISSETTY_HTTP__ACCEPT_INVALID_CERTS` and `WISSETTY_HTTP__ROOT_CERT_PATHS`, also with the `FORGE_` prefix, and `SSL_CERT_FILE` and `SSL_CERT_DIR`
- `TMUX`, `TMUX_PANE`, `TMUX_TMPDIR` and the internal `_WISSETTY_TERM_OUTPUT`, because they choose which [terminal text](zsh.md#terminal-output-in-tmux) is sent
- `WISSETTY_RESTRICTED`, unless it turns restricted mode on
- `WISSETTY_DISABLE_HOOKS`, because hooks can protect your files

The list cannot cover every program. A `.env` file can still change other settings, for example the model or the address of a provider (`OPENAI_URL`) when its key is imported, so be careful in projects you do not trust.

## Project files and their scopes

| What | In the project | For all projects, in the data directory |
| --- | --- | --- |
| [Instructions](customization.md#write-agentsmd-instructions) | `AGENTS.md` in the root of the repository, the current directory and the directories between them | `AGENTS.md` |
| [Agents](customization.md#define-an-agent) | `.wissetty/agents/` | `agents/` |
| [Skills](customization.md#create-a-skill) | `.wissetty/skills/`, `.agents/skills/` | `skills/`, and `~/.agents/skills/` in the home directory |
| [Commands](customization.md#create-and-run-a-custom-command) | `.wissetty/commands/` | `commands/` |
| [MCP servers](mcp.md) | `.mcp.json` | `.mcp.json` |
| Settings | – | `.wissetty.toml` |
| [Permission rules](security-and-privacy.md#restricted-mode-and-permission-rules) | – | `permissions.yaml` |
