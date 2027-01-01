# Agent for editors

You use Wissetty in the chat of an editor that supports the [Agent Client Protocol](https://agentclientprotocol.com/) (ACP). The editor starts Wissetty and shows its answers, its tool calls and its permission questions. This is an [experimental feature](README.md): it is off by default and can change or be removed.

## Turn it on or off

Choose **Agent for editors** in the list of [`/experiments` or `:experiments`](README.md#turn-an-experiment-on-or-off), or set it in the configuration file:

```toml
acp = true
```

To turn it on for one editor only, set `WISSETTY_ACP` to `true` in the `env` of the editor's configuration, as in the example for Zed below. While it is off, `wissetty acp` prints how to turn it on and ends.

## Set up your editor

The editor runs `wissetty acp`. If it does not find the program, use the full path, which `command -v wissetty` prints in a terminal.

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

- **Acpira:** create `~/.acpira/agents.json` on the computer where the agent runs, then choose `+` and **Wissetty** in its chat:

  ```json
  {
    "wissetty": { "name": "Wissetty", "command": "wissetty", "args": ["acp"] }
  }
  ```

- **ACP Patchbay:** open **Settings › Agents** of the extension, choose **Add custom…** and enter `wissetty acp`.

### Neovim

With agentic.nvim:

```lua
require("agentic").setup({
  provider = "wissetty",
  acp_providers = {
    ["wissetty"] = { name = "Wissetty", command = "wissetty", args = { "acp" }, env = {} },
  },
})
```

With avante.nvim:

```lua
require("avante").setup({
  provider = "wissetty",
  behaviour = { auto_approve_tool_permissions = false },
  acp_providers = {
    ["wissetty"] = { command = "wissetty", args = { "acp" } },
  },
})
```

**avante.nvim accepts every permission question for you by default.** In restricted mode only your rules that deny something then still protect you. Keep `auto_approve_tool_permissions = false` if you use it.

### JetBrains IDEs

In the AI Chat tool window choose **Add Custom Agent**. The IDE opens `~/.jetbrains/acp.json`:

```json
{
  "agent_servers": {
    "Wissetty": { "command": "wissetty", "args": ["acp"], "env": {} }
  }
}
```

We have not tried this yet, see [Tested editors](#tested-editors).

## Sign in

A chat needs a [provider and a model](../providers.md). If you already use Wissetty in a terminal, the editor uses the same login and the same model.

- **From the editor:** an editor that supports the sign-in in a terminal offers **Sign in to Wissetty**. It opens a terminal in which you choose a provider, sign in and choose a model. Then start a new chat.
- **In a terminal:** in other editors a new chat fails with a message that names what is missing. Run this command on the computer where the agent runs, as the same user:

  ```bash
  WISSETTY_ACP=true wissetty acp --setup
  ```

  In PowerShell, run `$env:WISSETTY_ACP = "true"` first and then `wissetty acp --setup`. If the editor sets `WISSETTY_CONFIG` for the agent, set it here too.

The same command changes the login later, for example to replace a wrong key. It always asks for the login again:

- A key is saved without a test. If the provider lists its models without checking the key, a wrong key only shows with the first message.
- The new login is saved before you choose the model. If you cancel the model, the old model stays, but the new login is used.
- For Ollama, vLLM, LM Studio, llama.cpp and Jan, Enter without a key removes a saved key.

## How it works

- Each chat is its own session in the directory that the editor names, usually the project. Several chats can work at the same time. Wissetty reads your configuration when a chat starts, so a change applies to a new chat.
- The chat uses the default agent `wissetty` with your configured model. Your `AGENTS.md`, skills, hooks and [MCP servers](../mcp.md) work as in the terminal.
- In [restricted mode](../security-and-privacy.md#restricted-mode-and-permission-rules) the editor shows each question with the complete command or path and the directory. If you close the question, the tool does not run. An editor can have a setting that answers such questions for you.
- Stopping the answer in the editor also ends the command that is running. The conversation is saved, and you can continue it in the same chat, or in a terminal with [`wissetty conversation`](../cli.md#conversations).
- MCP servers that you set up in the editor are connected with the first message and used only in that chat. Wissetty does not save or log their configuration. The [permission rules](../security-and-privacy.md#restricted-mode-and-permission-rules) apply to their tools too.

## Limits

- The editor cannot ask whether you trust the [`.mcp.json`](../mcp.md#trust-a-project-server) or the [hooks](../customization.md#trust-and-changes) of a project. Until you have answered that question once in a terminal, they are not used.
- A login that ends during a chat shows as an error of the message. Sign in again and send the message once more.
- If a variable or the definition of the agent sets another provider than the one you chose in the sign-in, a new chat still asks for a login. The message names the provider that needs it.
- You cannot choose the agent or the model in the editor, and it cannot open earlier conversations.
- File changes are shown as text, not as a diff. The editor gets no task list and no Wissetty commands.
- Messages can contain text and links to files, but no images or embedded files.
- The tool [`ask_user`](questions.md) cannot ask you anything. With `followup` the question appears as text, and your next message is the answer.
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

The editors were not tried on macOS and Windows. The sign-in from an editor was not tried yet.

## Background

[Issue #352](https://github.com/aigentist/wissetty/issues/352), and [#438](https://github.com/aigentist/wissetty/issues/438) for the sign-in. The choice of agent and model and saved conversations are planned in [#353](https://github.com/aigentist/wissetty/issues/353), diffs, plans, commands and questions in [#354](https://github.com/aigentist/wissetty/issues/354).
