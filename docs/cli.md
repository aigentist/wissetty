# Command-line reference

`wissetty --help` and `wissetty <command> --help` show the options of your installed version.

## Invocation and global flags

```text
wissetty [OPTIONS] [COMMAND]
```

Without a command, `wissetty` starts the [interactive mode](usage.md#interactive-tui). With `-p` or text from a pipe it answers once and exits.

| Option | Meaning |
| --- | --- |
| `-p`, `--prompt <text>` | Run one prompt and exit. Piped text is added as context. |
| `--follow-up` | [Experimental](experimental/follow-up.md): with `-p`, open a line for the next prompt after the answer |
| `-C`, `--directory <path>` | Work in this directory. It must be an existing directory. |
| `--agent <id>` | Use this [agent](customization.md#choose-an-agent) |
| `--conversation-id <id>` | Continue this conversation, or create it with this ID |
| `--conversation <file>` | Load a conversation from a JSON file, such as one saved by `conversation dump` |
| `--sandbox <name>` | Work in a Git worktree and branch with this name, created next to the repository if needed |
| `-e`, `--event <json>` | Send an event in JSON format to the agent |
| `--verbose` | Print more details |
| `-h`, `--help` | Show help |
| `-V`, `--version` | Show the version |

A failed command prints an error and exits with a status other than 0.

## Subcommands and aliases

Names in parentheses are aliases. `<…>` is required and `[…]` is optional.

### Setup and settings

| Command | Meaning |
| --- | --- |
| `provider login [provider]` | Sign in to a [provider](providers.md) |
| `provider logout [provider]` | Sign out |
| `provider list [--type <type>]` | List providers |
| `config path` | Print the path of the [configuration file](configuration.md) |
| `config list` | Print the effective configuration |
| `config get <key>` | Print `model`, `provider`, `commit`, `suggest` or `reasoning-effort` |
| `config set model <provider> <model>` | Set the default model |
| `config set commit <provider> <model>` | Set the model for commit messages |
| `config set suggest <provider> <model>` | Set the model for command suggestions |
| `config set reasoning-effort <effort>` | Set the reasoning effort |
| `config migrate` | [Copy ForgeCode data](moving-from-forgecode.md#copy-settings-and-data) to `~/.wissetty` |
| `zsh setup`, `bash setup` | Set up the [ZSH](zsh.md) or [Bash](bash.md) integration |
| `zsh doctor`, `bash doctor` | Check the integration |
| `setup [--shell <shell>]`, `doctor [--shell <shell>]` | The same for `zsh` or `bash`. Without the option, for the shell you are in. On Windows always for PowerShell |
| `zsh plugin`, `zsh theme`, `bash plugin`, `bash theme` | Print the plugin or theme for `eval` |
| `zsh keyboard`, `bash keyboard` | Show keyboard shortcuts |
| `zsh paste-image`, `bash paste-image`, `powershell paste-image` | Save the image of the clipboard and print its `@[path]`, or a message. The plugins use it for [Alt+V](experimental/paste-image.md) (experimental) |
| `powershell setup`, `powershell doctor`, `powershell plugin`, `powershell theme`, `powershell keyboard` | The same commands for [PowerShell](powershell.md). Windows has only these, the other systems only `zsh` and `bash` |
| `update` | Show how to update. It does not change anything. |
| `acp` | [Experimental](experimental/acp.md): work as an agent for an editor on stdin and stdout. The editor starts this command. |
| `acp setup [editor]` | [Experimental](experimental/acp.md#set-up-your-editor): add Wissetty to the configuration of an editor, or show what to enter there. It asks before it changes a file. |
| `acp login` | [Experimental](experimental/acp.md#sign-in): sign in to a provider and choose a model in the terminal. An editor can start it. |

### Conversations

`conversation` can also be written `session`.

| Command | Meaning |
| --- | --- |
| `conversation list` | List the conversations of the current directory |
| `conversation new` | Create a conversation and print its ID |
| `conversation resume <id>` | Continue in the interactive mode |
| `conversation show <id> [--md]` | Print the last answer, with `--md` as unformatted Markdown |
| `conversation info <id>` | Show details |
| `conversation stats <id>` | Show token usage and cost of all requests of the conversation, without its subagents |
| `conversation retry <id>` | Repeat the last request |
| `conversation compact <id>` | Shorten the conversation |
| `conversation clone <id>` | Copy the conversation |
| `conversation worktree <id> [leave\|remove]` | Show, leave or remove the [worktree of the agent](experimental/agent-worktree.md) (experimental) |
| `conversation rename <id> <name>` | Rename it |
| `conversation dump <id> [--html]` | Save it as JSON or HTML in the current directory |
| `conversation delete <id>` | Delete it. Run this in the directory it belongs to. |

### Git, commands and suggestions

| Command | Meaning |
| --- | --- |
| `commit [--preview] [--max-diff <bytes>] [hint…]` | Commit with a [generated message](usage.md#work-with-git), or only print it. The limit is 100000 bytes by default and at least 5000. |
| `suggest <description>` | Print a shell command for the description |
| `cmd list [--custom]` | List commands (`command`, `commands`) |
| `cmd execute <name> [text…]` | Send the saved prompt of a [custom command](customization.md#create-and-run-a-custom-command). Text after the name is sent together with it. Put `--` before the name if the text has words that start with a hyphen: `cmd execute -- check --diff`. |

`commit --preview` describes the staged changes, or the unstaged ones if nothing is staged. With a diff from a pipe, for example `git diff main | wissetty commit --preview`, it describes that diff instead. If the pipe is empty, it uses the changes of the repository.

### MCP

| Command | Meaning |
| --- | --- |
| `mcp list`, `mcp show <name>` | Show [MCP servers](mcp.md) |
| `mcp edit` | [Experimental](experimental/mcp-commands.md): open a file with MCP servers in your editor |
| `mcp toggle` | [Experimental](experimental/mcp-commands.md): turn the MCP servers in your own file on or off in a list |
| `mcp import <json> [--scope local\|user]` | Add servers |
| `mcp remove <name> [--scope local\|user]` | Remove a server |
| `mcp reload` | Read the servers and tools again |
| `mcp login <name> [--ssh]`, `mcp logout <name\|all>` | Sign in to a server with OAuth, or sign out. `--ssh` shows the command for a [login over SSH](mcp.md#authenticate-with-oauth) |

### Lists and information

| Command | Meaning |
| --- | --- |
| `agent list` (`agent ls`) | List agents |
| `agent show <id> [--builtin]` | Print the definition of an agent, or with `--builtin` the built-in one even if a file replaces it. See [Change a built-in agent](customization.md#change-a-built-in-agent). |
| `list agent [--custom]` | List agents |
| `list provider [--type <type>]` | List providers |
| `list model` | List models of the providers you are signed in to. `[empty]` means that the provider does not report the value. |
| `list config`, `list mcp`, `list cmd` | The same as `config list`, `mcp list` and `cmd list` |
| `list conversation [--parent <id>]` | List conversations, or those started by sub-agents of the given one |
| `list tool <agent>` | List the tools of an agent. See [Tools](tools.md). |
| `list skill [--custom]` | List [skills](customization.md#create-a-skill). `--custom` leaves out the built-in ones. |
| `list hook` | List the [hooks](customization.md#list-hooks) of the user and the project, and whether they run |
| `hook edit` | Open a file with [hooks](customization.md#edit-hooks) in your editor |
| `list permission` | List the [permission rules](security-and-privacy.md#see-and-change-the-rules) of restricted mode |
| `permission edit` | Open the file with the [permission rules](security-and-privacy.md#see-and-change-the-rules) in your editor |
| `permission remove` | Choose a [permission rule](security-and-privacy.md#see-and-change-the-rules) and remove it. Needs a terminal. |
| `experiments` | Show the [experimental features](experimental/README.md#turn-an-experiment-on-or-off) and turn them on or off. Without a terminal it only prints the list. |
| `restricted [on\|off]` | Turn [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules) on or off and save it. Without a value it changes to the other state. |
| `list file` | List the files and directories below the current directory, also hidden ones, without those ignored by Git |
| `info [--conversation-id <id>]` | Show version, paths and session |
| `logs [-n <lines>] [--no-follow] [-l] [-f <file>]` | Show the last lines of the [logs](troubleshooting.md#collect-and-redact-logs), 20 by default, and follow them. `-l` (`--list`) lists the log files, `-f` (`--file`) chooses one. |
| `banner` | Print the banner |

`list` also accepts the plural names `agents`, `providers`, `models`, `commands`, `configs`, `tools` and `mcps`, and `session` for `conversation`.

### Pickers for scripts

`select` opens a list in the terminal and prints your choice, or nothing if you cancel. If no provider is set up yet, it asks for one first. Messages go to stderr, so stdout has only your choice. `select file` says on stderr when there are no files, and `select mcp` when there are no matching servers. `--query` fills in the search.

| Command | Prints |
| --- | --- |
| `select model` | Model ID, then provider ID |
| `select provider [--configured]` | Provider ID |
| `select agent`, `select command`, `select file`, `select reasoning-effort` | The chosen value |
| `select conversation [--parent <id>]` | Conversation ID |
| `select mcp [--remote]` | [Experimental](experimental/mcp-commands.md): name of an MCP server, with `--remote` only of a remote one |

## Machine-readable output

`--porcelain` prints a plain table without colours: a header line, then one line per entry, in columns separated by at least two spaces. It works with `agent list`, `list`, `info`, `config`, `mcp`, `provider`, `cmd` and with `conversation list`, `stats` and `clone`.

```bash
wissetty list model --porcelain
wissetty conversation list --porcelain
```

`conversation dump <id>` saves a whole conversation as JSON.

## JSONL processing

`data` sends each line of a JSONL file to the default model and forces the answer into a JSON schema. Use it to classify or extract data in bulk.

`tickets.jsonl`:

```json
{"id": 1, "text": "I cannot log in since the update"}
{"id": 2, "text": "Please add a dark mode"}
```

`schema.json`:

```json
{
  "type": "object",
  "properties": {
    "category": { "type": "string", "enum": ["bug", "feature", "question"] }
  },
  "required": ["category"]
}
```

`prompt.md`:

```text
Classify this support ticket: {{text}}
```

```bash
wissetty data --input tickets.jsonl --schema schema.json --user-prompt prompt.md
```

| Option | Meaning |
| --- | --- |
| `--input <file>` | JSONL file with one JSON value per line |
| `--schema <file>` | JSON schema of the answer |
| `--system-prompt <file>` | Text of the system prompt |
| `--user-prompt <file>` | [Handlebars](https://handlebarsjs.com/) template, filled with the fields of the line. Without it, the line itself is sent. |
| `--concurrency <n>` | Requests at the same time, default 10 |

The output has one line per answer, `{"input": …, "output": …}`, in the order in which the answers arrive. Keep an ID in the input to match them. Every line is a separate request that your provider may charge for.
