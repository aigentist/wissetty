# Troubleshooting

## Check the binary and effective settings

```bash
wissetty --version
command -v wissetty       # which program runs
wissetty config path      # which configuration file is used
wissetty config list      # the settings after files and variables are applied
wissetty info             # version, paths, provider and model
```

- **`command not found`:** add the directory of the program to your `PATH` and open a new terminal. The install script uses `~/.local/bin`, the [Windows download](getting-started.md#windows-without-npm) `%LOCALAPPDATA%\Programs\wissetty`, and a build from source `~/.cargo/bin` (on Windows `%USERPROFILE%\.cargo\bin`).
- **The build stops with a missing linker or C compiler:** install the tools for [your system](getting-started.md#build-from-source).
- **`Failed to read the Wissetty configuration`:** the configuration file or a `WISSETTY_*` variable has an invalid value. Compare it with [Configuration](configuration.md#toml-and-schema).
- **A change in the file has no effect:** an environment variable or a `.env` file sets the same key and wins. `wissetty config list` shows the result. In the shell, a session choice may also apply; `:config-reload` removes it.
- **Settings or conversations of ForgeCode appear:** Wissetty still uses the ForgeCode directory. See [Moving from ForgeCode](moving-from-forgecode.md).
- **Boxes or question marks instead of icons:** install a [Nerd Font](https://www.nerdfonts.com/) or set `NERD_FONT=0`.
- **`No such device or address`:** the command needs a terminal, for example to show a picker. Name everything it could ask for as an argument.

## Provider and model failures

[Diagnose authentication and model errors](providers.md#diagnose-authentication-and-model-errors) lists the common messages. In addition:

- **Certificate errors behind a company proxy:** add the proxy's certificate to [`http.root_cert_paths`](configuration.md#http-network-connections). This covers model providers, OAuth sign-in and the `fetch` tool, but not yet Amazon Bedrock, the AWS and Google sign-in, and MCP servers. A file that cannot be used is skipped, with a warning in the log.
- **The saved credentials are damaged or cannot be read:** Wissetty does not change `.credentials.json` until the problem is solved. Correct the file at the reported position or its permissions. If you cannot repair it, move it away and sign in again.
- **Timeouts with slow local models:** raise `http.read_timeout_secs`.
- **Errors about several system messages:** set `merge_system_messages = true`.
- **Errors about tools:** the model does not support tool calls. Choose another one, or set `tool_supported = false` to chat without tools.
- **The agent stops and asks whether to continue:** it reached `max_requests_per_turn` or `max_tool_failure_per_turn`.
- **`The model reached its token limit before it wrote any text or tool call`:** the model used all its tokens for reasoning, or the context is full. Raise [`max_tokens`](configuration.md), lower the reasoning effort, or shorten the conversation with `/compact`.
- **`The model refused to generate a response`:** the provider blocked the answer, for example with a safety filter or a guardrail. Rephrase the request or choose another model.
- **`Gemini returned a broken answer` or `Bedrock returned a broken answer`:** Wissetty already repeated the request. Try again later or choose another model. The message names the reason of the provider.
- **`Gemini stopped before the answer was complete`:** Gemini ended the answer for the reason in the message, and Wissetty does not repeat the request.
- **A long command is cut off:** raise `tool_timeout_secs`.
- **Output of a background process is missing:** Wissetty stops collecting output one second after the command itself has ended. Redirect the output of the process to a file.

To see exactly what is sent, set `debug_requests` to a file path, repeat the prompt, and remove the setting again. The file contains your prompts and code.

## Missing conversations or commands

- **`The database … is damaged`:** `.wissetty.db` in the data directory cannot be read. Close Wissetty and move the file to another directory, together with `.wissetty.db-wal` and `.wissetty.db-shm` if they exist. Wissetty then starts with an empty database. Keep the old files, because they contain your conversations and SQLite tools may be able to recover them.
- **`Failed to open the database …`:** another process may be using the file, or you may not write to it. Wissetty first says `Cannot open the database … yet` and tries again for about a minute before it shows this error. Close other Wissetty processes and check the permissions of the file and its directory.
- **A conversation is missing from the list:** lists show only conversations of the current directory. Change to the directory where you started it, or open it by its ID with `wissetty conversation resume <id>`.
- **Deleting reports that a conversation does not belong to this directory:** run the command in the directory where you started the conversation.
- **Your agent, skill or command is missing:** start Wissetty in the root directory of the project, not below it, because only the directories listed in [Discovery and precedence](customization.md#discovery-and-precedence) are read. Then run `wissetty agent list` or `wissetty cmd list --custom`: a warning names every agent or command file that was left out because it is invalid, and the reason.
- **`:doctor`, `:kb`, `:usage` or `:restricted` does not work in the shell:** use `wissetty zsh doctor` and `wissetty zsh keyboard`, or the same with `bash` or `powershell`. `/usage` and `/restricted` exist only in the interactive mode.

## Shell and MCP diagnostics

```bash
wissetty zsh doctor     # or: wissetty bash doctor, wissetty powershell doctor
```

- **`command not found: :` or nothing happens:** the plugin is not loaded. Run `wissetty zsh setup`, then `exec zsh`.
- **A new `:` command is not found after an update:** a shell loads the plugin only when it starts, so shells that were open during the update keep the old one. Run `exec zsh` or `exec bash` in each of them, or open a new terminal.
- **A `:` line does nothing in Bash:** `:` is also a command of Bash that ignores its text. The plugin is not loaded, or the shell is a login shell that does not read `.bashrc`. Run `wissetty bash doctor`.
- **PowerShell reports that `:` is not recognized:** the plugin is not loaded. Run `wissetty powershell doctor`. It also finds an [execution policy](powershell.md#set-up-the-plugin-and-theme) that keeps PowerShell from loading the profile. Windows PowerShell 5.1 and `cmd.exe` do not have the `:` commands; start `pwsh`.
- **`:` commands start `forge`:** the ForgeCode plugin is still loaded in `.zshrc`. See [Switch the ZSH integration](moving-from-forgecode.md#switch-the-zsh-integration).
- **`/copy` or `:copy` reports `Sent to the terminal with OSC 52`, but the clipboard has not changed:** the terminal or tmux ignored the text. See [Copy over SSH](zsh.md#copy-over-ssh).
- **The setup reports incomplete markers:** `.zshrc`, `.bashrc` or the PowerShell profile contains only one of the two marker lines. Restore the other one or delete the rest of the block, then run the setup again.

For MCP:

```bash
wissetty mcp list
wissetty mcp show <name>
wissetty mcp reload
```

- **A project server is ignored:** the project's `.mcp.json` was rejected, or not accepted yet. Without a terminal Wissetty cannot ask. See [Trust a project server](mcp.md#trust-a-project-server).
- **`An error occurred while reading config at: …`:** the named `.mcp.json` is empty or not valid. Correct it. The line below the message says what is wrong and where.
- **A local server does not start:** run its `command` with its `args` in the terminal and read the error.
- **A remote server refuses access:** sign in again with `wissetty mcp logout <name>` and `wissetty mcp login <name>`. If a header uses `{{env.NAME}}`, check that the variable is set.
- **The browser cannot connect to `127.0.0.1` or `localhost` after an MCP login:** Wissetty runs on another computer, for example over SSH. Forward the port, see [Authenticate with OAuth](mcp.md#authenticate-with-oauth).
- **The provider rejects the redirect URI of an MCP login, such as `AADSTS50011` from Microsoft Entra ID:** set [`redirectUri`](mcp.md#authenticate-with-oauth) to the address exactly as it is registered. `localhost` and `127.0.0.1` can count as different addresses.
- **`MCP handshake with protocol version … failed`:** the server may need another version. Set its [`protocolVersion`](mcp.md#set-the-protocol-version), then run `wissetty mcp reload`.
- **`Connecting to the MCP server took longer than …`:** the server starts slowly, for example because it is downloaded first. Raise its [`connectTimeout`](mcp.md#connect-local-and-remote-servers).
- **A tool needs a long time:** raise the `timeout` of its server.

## Collect and redact logs

```bash
wissetty logs                  # follow the current log
wissetty logs -n 200 --no-follow
wissetty logs --list           # all log files
```

Logs are in `logs/` in the data directory, one file per day, kept for 7 days. For more detail set the level for one run:

```bash
WISSETTY_LOG=forge=debug wissetty
```

`wissetty logs` needs the `tail` program, which Windows does not have. `wissetty logs --list` shows the files, so you can open them in an editor.

If you cannot solve the problem, open an [issue](https://github.com/aigentist/wissetty/issues) with the version, your operating system, what you did and the error message. Before you attach a log or an exported conversation, remove API keys, private paths, prompts and code. Report security problems [privately](../SECURITY.md).
