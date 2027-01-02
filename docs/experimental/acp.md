# Agent for editors

You use Wissetty in the chat of an editor that supports the [Agent Client Protocol](https://agentclientprotocol.com/) (ACP). The editor starts Wissetty and shows its answers, its tool calls, its changes to files and its questions. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn it on or off

Choose **Agent for editors** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
acp = true
```

To turn it on for one editor only, set `WISSETTY_ACP` to `true` in the `env` of the editor's configuration, as `wissetty acp setup` does. While it is off, `wissetty acp` prints how to turn it on and ends.

## Set up your editor

Run this in a terminal and choose your editor, or add its name, for example `wissetty acp setup zed`:

```sh
wissetty acp setup
```

| Name | Editor | What the command does |
| --- | --- | --- |
| `zed` | Zed | Edits `settings.json` |
| `jetbrains` | JetBrains IDEs | Edits `~/.jetbrains/acp.json` |
| `acpira` | VS Code with Acpira | Edits `~/.acpira/agents.json` |
| `acp-patchbay` | VS Code with ACP Patchbay | Shows what to enter |
| `agentic-nvim`, `avante-nvim` | Neovim | Shows the Lua code to add |
| `other` | Any other client | Shows command, argument and environment |

Before it edits a file, the command shows the file and the new entry and asks. It keeps your comments and other agents, and saves a copy of the old file next to it, with `.bak.` and the time in the name. The copy can contain the same API keys as the file. If Wissetty already has an entry, your own values stay: only missing ones are added, and `WISSETTY_ACP` is set to `true`. To get a new path of the program, delete the entry and run the command again. Without a terminal the command changes no file.

The entry turns the agent on for this editor only and has the full path of the program, because an editor started from the desktop may not find `wissetty`. The sections below show the entries for a setup by hand. If the editor does not find the program there, use the full path, which `command -v wissetty` prints in a terminal.

If you have not used Wissetty before, [sign in](#sign-in) from the editor or in a terminal.

### Zed

Add this to `settings.json`:

```json
{
  "agent_servers": {
    "Wissetty": {
      "type": "custom",
      "command": "wissetty",
      "args": ["acp"],
      "env": { "WISSETTY_ACP": "true" }
    }
  }
}
```

Then open the agent panel and choose `+` and **Wissetty**.

For a project that Zed opens over SSH, the setting stays on your computer, but Zed runs the command on the server. Wissetty must be installed and set up there, and a full path must exist there.

### VS Code

VS Code needs an extension that supports ACP.

- **Acpira:** add this to `~/.acpira/agents.json` on the computer where the agent runs, then choose `+` and **Wissetty** in its chat:

  ```json
  {
    "wissetty": {
      "name": "Wissetty",
      "command": "wissetty",
      "args": ["acp"],
      "env": { "WISSETTY_ACP": "true" }
    }
  }
  ```

  Acpira imports agents from its old setting `acpira.agents` only while this file is missing. If you use that setting, open Acpira once before you create the file. The command does not know a directory that you set with `ACPIRA_HOME`.

- **ACP Patchbay:** [turn the experiment on](#turn-it-on-or-off), open **Settings › Agents** of the extension, choose **Add custom…** and enter `wissetty acp`.

### Neovim

With agentic.nvim:

```lua
require("agentic").setup({
  provider = "wissetty",
  acp_providers = {
    ["wissetty"] = { name = "Wissetty", command = "wissetty", args = { "acp" }, env = { WISSETTY_ACP = "true" } },
  },
})
```

With avante.nvim:

```lua
require("avante").setup({
  provider = "wissetty",
  behaviour = { auto_approve_tool_permissions = false },
  acp_providers = {
    ["wissetty"] = { command = "wissetty", args = { "acp" }, env = { WISSETTY_ACP = "true" } },
  },
})
```

**avante.nvim accepts every permission question for you by default.** In restricted mode only your rules that deny something then still protect you. Keep `auto_approve_tool_permissions = false` if you use it.

### JetBrains IDEs

Add this to `.jetbrains/acp.json` in your home directory, with the full path of the program, and restart the IDE:

```json
{
  "agent_servers": {
    "Wissetty": {
      "command": "/full/path/to/wissetty",
      "args": ["acp"],
      "env": { "WISSETTY_ACP": "true" }
    }
  }
}
```

We have not tried this yet, see [Tested editors](#tested-editors).

## Sign in

A chat needs a [provider and a model](../providers.md). If you already use Wissetty in a terminal, the editor uses the same login and the same model.

- **From the editor:** an editor that supports the sign-in in a terminal offers **Sign in to Wissetty**. It opens a terminal in which you choose a provider, sign in and choose a model. The first time it also asks about [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules). Then start a new chat.
- **In a terminal:** in other editors a new chat fails with a message that names what is missing. Run this command on the computer where the agent runs, as the same user:

  ```bash
  WISSETTY_ACP=true wissetty acp login
  ```

  In PowerShell, run `$env:WISSETTY_ACP = "true"` first and then `wissetty acp login`. If the editor sets `WISSETTY_CONFIG` for the agent, set it here too.

The same command changes the login later, for example to replace a wrong key. It always asks for the login again:

- A key is saved without a test. If the provider lists its models without checking the key, a wrong key only shows with the first message.
- The new login is saved before you choose the model. If you cancel the model, the old model stays, but the new login is used.
- For Ollama, vLLM, LM Studio, llama.cpp and Jan, Enter without a key removes a saved key.

## How it works

- Each chat is its own session in the directory that the editor names, usually the project. Several chats can work at the same time. Wissetty reads your configuration when a chat starts, so a change applies to a new chat.
- A new chat starts with the default agent `wissetty` and your configured model. You can [choose others](#choose-the-agent-the-model-and-the-reasoning-level) for it. Your `AGENTS.md`, skills, hooks and [MCP servers](../mcp.md) work as in the terminal.
- In [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules) the editor shows each question with the complete command or path and the directory. If you close the question, the tool does not run. An editor can have a setting that answers such questions for you.
- A change to a file by the tools `write`, `patch`, `multi_patch`, `plan`, `undo` and `remove` is shown as a diff. A removed file is a diff that deletes everything.
- The task list of the agent is shown as the plan of the chat and updated during the work.
- The editor offers [commands](#commands) after `/`.
- With the experiment [questions during the work](questions.md), a question of the agent is shown as a form, if the editor supports forms. If you choose `Type your own answer…`, a second form asks for the text. If you close the form, the agent stops and waits for your next message.
- Stopping the answer in the editor also ends the command that is running. The conversation is saved, and you can continue it in the same chat, or in a terminal with [`wissetty conversation`](../cli.md#conversations).
- MCP servers that you set up in the editor are connected with the first message and used only in that chat. Wissetty does not save or log their configuration. The [permission rules](../security-and-privacy.md#restricted-mode-and-permission-rules) apply to their tools too.

## Choose the agent, the model and the reasoning level

An editor that supports the configuration options of the protocol offers three selections in the chat:

- **Agent:** the [agents](../customization.md) that Wissetty knows in this directory.
- **Model:** the models of the providers that you are signed in to, grouped by provider.
- **Reasoning:** a level, or the default of the agent. All levels are offered for each model, also those that it does not support.

A choice applies only to this chat and is not saved: your configuration, other chats and the terminal keep their values. While Wissetty works on a message, the choice waits for the next one. A subagent with a model of its own keeps it.

## Open saved conversations

An editor that supports it lists the saved conversations of the project and opens them, also those that you started in a terminal. The editor first shows the whole conversation, then you continue it. This includes the messages that a compaction replaced by a summary; the model still gets only the summary.

The list has at most as many conversations as the setting `max_conversations` allows. An editor can also ask for the conversations of all directories that still exist, as Zed does for its import.

To continue a conversation from the editor in a terminal, use [`wissetty conversation`](../cli.md#conversations) in the same directory. Do not work on one conversation in both places at the same time: the last one that saves wins.

## Commands

| Command | What it does |
| --- | --- |
| `/compact` | Shortens the conversation to free up context |
| `/name text` | Runs your [custom command](../customization.md#create-and-run-a-custom-command) `name` with the text |

The list is read when a chat starts or is opened. A message that starts with `/` and an unknown name goes to the agent as a normal text. The name `compact` always means the built-in command. The other commands of the terminal are not available.

## Limits

- An opened conversation starts with the default agent and your configured model, not with those it used last.
- Messages that a compaction replaced before this feature existed are not saved. A note stands in their place. The same applies to a copy of a compacted conversation.
- An opened conversation shows what you typed, but not attached files or piped input.
- If a provider has no saved model list and a new one cannot be loaded within 10 seconds, or only after a new sign-in, a chat offers only the models that your agents use from it.
- On Windows, conversations that you started with `wissetty -C <directory>` are not in the list of the project, only in the list of all directories.
- The editor cannot ask whether you trust the [`.mcp.json`](../mcp.md#trust-a-project-server) or the [hooks](../customization.md#trust-and-changes) of a project. Until you have answered that question once in a terminal, they are not used.
- A login that ends during a chat shows as an error of the message. Sign in again and send the message once more.
- If a variable or the definition of the agent sets another provider than the one you chose in the sign-in, a new chat still asks for a login. The message names the provider that needs it.
- You cannot fork, rename or delete a conversation in the editor.
- An opened conversation shows earlier changes to files as text, not as a diff, and no task list until the agent changes it.
- You cannot accept or reject single parts of a diff. The diff appears after the change. The content of a file that is not text is shown with replaced characters.
- Files that a shell command changes are not shown as a diff.
- The task list of a subagent is not shown.
- In an editor without forms the tool [`ask_user`](questions.md) cannot ask you anything. The agent is told so and goes on with an assumption. With `followup` the question appears as text, and your next message is the answer.
- Messages that you send from the editor can contain text and links to files, but no images or embedded files.
- A chat works on one message at a time. A message sent during the work is refused, unless the editor keeps it until the end.
- The output of a command appears when the command has ended, in the form that the model gets.
- A [`.env` file](../configuration.md#environment-variables-and-env) is read once, from the directory in which the editor starts Wissetty. That of another project is not used.
- MCP servers of the editor can use stdio or streamable HTTP, but not SSE. A server that needs the [protocol version](../mcp.md#set-the-protocol-version) `2026-07-28` must be in `.mcp.json`.

## Tested editors

Tried by hand on Linux in restricted mode, with a scripted model:

| Editor | Client | Result |
| --- | --- | --- |
| Zed 1.33.0 | built in | Works: answers, reasoning, tool calls, accept, reject and stop |
| VS Code 1.151.1 | Acpira 2.2.9 | Works: answers, reasoning, tool calls, accept, reject and stop |
| VS Code 1.151.1 | ACP Patchbay 1.6.0 | Works: answers, tool calls, accept and reject. Stop not tried. |
| Neovim 0.13.0-dev | agentic.nvim `cbc1fc9` | Works: answers, reasoning, tool calls, accept, reject and stop |
| Neovim 0.13.0-dev | avante.nvim `907003a` | Works: answers, reasoning and tool calls. It accepts questions itself unless you change the setting above; answering them by hand was not tried. |
| PyCharm, RustRover, JetBrains Air | built in | Not tried |

The editors were not tried on macOS and Windows. The sign-in from an editor, the selections, the saved conversations, diffs, the task list, commands and forms were not tried in an editor yet, only with a test client. They use stable parts of the protocol, but an editor can show them differently or not at all.

## Background

[Issue #352](https://github.com/aigentist/wissetty/issues/352), and [#438](https://github.com/aigentist/wissetty/issues/438) for the sign-in. The selections and saved conversations: [#353](https://github.com/aigentist/wissetty/issues/353) and its [decision record](../decisions/2027-01-01-acp-sessions.md). Diffs, plans, commands and questions: [#354](https://github.com/aigentist/wissetty/issues/354) and its [decision record](../decisions/2027-01-01-acp-diffs-plans-commands-questions.md).
