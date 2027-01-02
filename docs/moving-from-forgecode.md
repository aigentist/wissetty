# Moving from ForgeCode

Wissetty reads the settings of ForgeCode, so you can try it before you change anything. This guide moves an existing setup step by step. ForgeCode keeps working until you remove it.

## What is different from ForgeCode

In short, after versions 1.0 to 1.3:

- **More places to work:** the `:` commands work in Bash and PowerShell too, not only in ZSH, and editors can use Wissetty as an experiment.
- **Faster:** the agent searches large projects about as fast as ripgrep, and slow MCP servers no longer hold up your messages.
- **Safer:** restricted mode really restricts, and a project cannot run code through its `.env` file.
- **Private:** no telemetry, and no server between you and your model provider.
- **New:** hooks, a status line, and twelve experiments that you can turn on.

The comparison is with the last state of ForgeCode, commit `a22b49288` of 31 October 2026, and lists the most important changes. The [releases](https://github.com/aigentist/wissetty/releases) describe all of them. Features that no longer exist are [listed below](#legacy-names-and-removed-features).

### Shell and prompt

- **Native Bash support.** ForgeCode has `:` only in ZSH. Wissetty brings it to [Bash](bash.md) 4.4 or newer, the default shell of most Linux distributions, with the same commands, pickers, Tab completion and prompt status. `wissetty bash setup` installs it, and no framework is needed. [ble.sh](bash.md#use-blesh) is supported as an option.
- **PowerShell support on Windows.** The `:` commands work in [PowerShell](powershell.md) 7.4 or newer. The Windows program supports only PowerShell; `wissetty zsh` does not exist there.
- **Your own prompt.** The status of Wissetty can be shown in [Powerlevel10k, Starship or oh-my-posh](prompt.md). The built-in skill `customize-prompt` helps to set it up.
- **Status line.** While the agent works, a [line](usage.md#status-line) shows the model, how full the context is, when it will be compacted, and the tokens per second.
- **Long pasted texts** become [one short line](usage.md#paste-long-texts) in the prompt. The agent gets the full text.
- `:copy` also works [over SSH](zsh.md#copy-over-ssh), if your terminal supports it.
- Alt+: puts `:` before the text you typed, and Alt+E opens the text in your editor, in ZSH and Bash.
- In tmux, the agent can see [the last lines of your terminal](zsh.md#terminal-output-in-tmux), such as an error message. This is off until you turn it on.
- Text after the name of your own command, as in `/check only the docs`, is sent together with the saved prompt. ForgeCode sent the text instead of the prompt.

### Speed and long conversations

- **Fast search.** A search in the source code of Firefox, with 462,506 files, takes 0.37 seconds. Before version 1.3, which still searched file by file like ForgeCode, it took 17 to 24. Measured on Linux with 20 cores and files already in memory.
- **Complete search results.** Filters such as `*.{ts,tsx}` and `src/**` work as in ripgrep. In ForgeCode they found nothing, so the agent could conclude that a text does not exist. A file that cannot be read no longer ends the search. Hidden files are searched too, including `.env` if no ignore rule excludes it. See [`fs_search`](tools.md#fs_search).
- **Compaction at the right time.** Long conversations are shortened based on the tokens that the provider counted. ForgeCode often estimated far too few. Your recent messages and corrections stay, and there is one summary of limited size instead of a growing number.
- New files in the project no longer change the start of a conversation, so the provider can reuse its prompt cache.
- A command that starts a background process, such as `npm run dev &`, returns when the command itself has ended. ForgeCode waited until the time limit.
- Very long command output and very large web pages no longer fill up the memory.

### Security

- When [restricted mode](security-and-privacy.md#restricted-mode-and-permission-rules) creates `permissions.yaml`, the file allows only reading, and Wissetty asks about everything else. In ForgeCode it allowed everything, so restricted mode had no effect. An existing file is not changed, so check yours.
- "Accept and Remember" stores exactly the command you accepted, with the directory it runs in. ForgeCode stored `git status*` for every directory, which also allowed `git status; rm -rf .`. Rules saved earlier are not changed and still apply everywhere, so check yours. A file is remembered for its project only, not for the whole computer.
- In restricted mode, an `allow` rule with a wildcard, such as `git *`, no longer allows a command line that can run another command. Wissetty asks instead.
- Rules for reading and writing apply to the real file, also when the path is a symbolic link.
- Restricted mode also checks MCP tools. If you already have a `permissions.yaml`, it asks about them until you add an `mcp` rule.
- A project's `.env` file can no longer set variables that run code, such as `BASH_ENV` or `LD_PRELOAD`, or turn protection off. It also cannot set a proxy, trusted certificates or options of package managers; set these in your shell.
- Before you accept a project's `.mcp.json`, you see the commands and addresses in it. ForgeCode showed only the path of the file.
- `fetch` no longer follows a redirect to another site without a check.

### Privacy

- No telemetry. Logs stay on your computer and are kept for 7 days.
- No Forge Services: API keys, workspace indexes and source code are no longer sent there. The agent searches your files locally.
- No automatic updates and no automatic extension installs.

### Models and images

- Current Claude, GPT and Gemini models are in the lists, up to Claude Opus 5.6 and Fable 5.2, GPT-6.3 and Gemini 4, along with GLM-5.4 for z.ai.
- **Local models:** turning thinking off works with vLLM, Ollama, llama.cpp, Jan and LM Studio, and these models get their earlier thinking back.
- **Images** work with Amazon Bedrock, where every request with an image failed, and the agent can read them with local servers such as vLLM.
- Claude on Amazon Bedrock works with thinking turned on.
- Tools with optional parameters work with Gemini and with strict providers such as Kimi.
- One failing provider no longer hides the models of the others, and choosing a model asks the provider first instead of using a list that is up to 7 days old.
- The [`[http]` settings](configuration.md#http-network-connections), such as the certificate of a company proxy, also apply to `fetch` and to signing in with OAuth.

### MCP

- All servers connect in the background, and a message in a conversation waits at most about [2 seconds](mcp.md#slow-servers) for them. The tools of a slower server follow with a later message.
- Signing in also works [over SSH and for servers with a private address](mcp.md#authenticate-with-oauth). Expired tokens are refreshed instead of sent to the server.
- Servers with many tools show all of them. Results with links, resources or structured data reach the agent instead of failing.
- The `timeout` of a server limits its tool calls. ForgeCode ignored it.

### Hooks, subagents and skills

- **Hooks.** Your own commands can [run at fixed points](customization.md#run-your-own-commands-with-hooks), for example to block `git push` or to let the agent continue until the tests pass. Hooks of a project run only after you accept them.
- **Subagents.** When one of several parallel tasks fails, the results of the others stay. The agent can ask a subagent [a follow-up question](tools.md#task) with every provider.
- Agents that work in parallel ask one question at a time.
- Six [skills](customization.md#built-in-skills) are built in: `create-skill`, `create-agent`, `create-command`, `create-plan`, `execute-plan` and `customize-prompt`.

### Files, scripts and errors

- A patch that does not match the file exactly is rejected and the file stays unchanged. Syntax is checked on your computer after an edit.
- [Undo](usage.md#undo-file-changes) also removes a file that the agent created.
- One stray Windows line ending no longer converts the whole file.
- A missing attachment stops the message and names every path that was not found.
- `wissetty -p` ends with exit code 1 when it fails, so scripts and CI notice it. ForgeCode ended with 0.
- The limits for requests and failed tools really stop the agent.
- A damaged file with saved keys is reported and left as it is. In ForgeCode the next login replaced it, and all other keys were lost.
- One invalid agent or command file no longer stops all others from loading.

### Experiments

[Experiments](experimental/README.md) are off until you turn them on with `:experiments`, and they can still change. Most were tried only on Linux. Some of them:

- **Use Wissetty in your editor** through the [Agent Client Protocol](experimental/acp.md).
- **Talk to the agent while it works:** [write to it](experimental/messages.md) without stopping it, or [answer its questions](experimental/questions.md).
- **Continue below the answer** with [follow-up prompts](experimental/follow-up.md).
- **Watch each subagent** in the [agent view](experimental/agent-view.md).
- **Work with screenshots:** [paste one with Alt+V](experimental/paste-image.md), and [see images](experimental/images.md) in Kitty and Ghostty.
- **Keep your checkout untouched** while the agent works in [its own worktree](experimental/agent-worktree.md).

## Install alongside ForgeCode

[Install Wissetty](getting-started.md#install-wissetty) in any of the ways for your system. The command is `wissetty`, so it does not replace an installed `forge`.

## Copy settings and data

Until `~/.wissetty` exists, Wissetty works directly in the ForgeCode directory (`~/.forge` or `~/forge`) and both programs write to the same files. Give Wissetty its own copy before you start using it:

```bash
wissetty config migrate
wissetty config path
```

The second command should now print a path in `~/.wissetty`.

| ForgeCode | Wissetty |
| --- | --- |
| `.forge.toml` | `.wissetty.toml` |
| `.forge.db` (conversations) | `.wissetty.db` |
| `.forge_history` | `.wissetty_history` |
| credentials, agents, skills, commands and other files | same name |
| `logs`, `cache`, `builtin_skills` | not copied |

If the directory already holds a file under both names, for example because you used Wissetty in it, both keep their name, Wissetty uses the new one, and the command tells you.

The old directory is not changed. The copy contains your API keys, so protect `~/.wissetty` like the original.

## Select a provider and model

```bash
wissetty info
```

The `forge_services` provider was removed. If it was your default, prompts fail with `Provider ForgeServices is not available`. Sign in to another provider and choose a model:

```bash
wissetty provider login
wissetty list model
wissetty config set model <provider> <model>
```

[Supported providers](providers.md#supported-providers) lists the available ones.

## Switch the ZSH integration

```bash
wissetty zsh setup
```

This replaces the block between `# >>> forge initialize >>>` and `# <<< forge initialize <<<` in your `.zshrc` and saves the previous file as `.zshrc.bak.<date>`. If you load the ForgeCode plugin or theme with your own lines outside that block, such as `eval "$(forge zsh plugin)"`, remove them yourself. Then open a new terminal and run:

```bash
wissetty zsh doctor
```

The `:` commands work as before, except for those [listed below](#legacy-names-and-removed-features). [ZSH integration](zsh.md) describes them. To use them in Bash as well, run `wissetty bash setup`, see [Bash integration](bash.md).

## Legacy names and removed features

The old names below still work. When both are present, the new name wins.

| Old | New |
| --- | --- |
| `FORGE_*` environment variables | `WISSETTY_*` |
| `.forge/agents`, `.forge/skills`, `.forge/commands` in projects | `.wissetty/…` |
| `forge-*.md` templates in custom agents | `wissetty-*.md` |
| agent `forge` (`:forge`, `--agent forge`) | `wissetty` |

`FORGE_BIN` is the exception: it is only used when it points to a `wissetty` binary.

These features are no longer available:

- **Workspace indexing and semantic search:** the `workspace` commands, `:index` and the `:workspace-*` commands. The agent searches your files locally instead.
- **Automatic updates:** `wissetty update` only tells you how to update.
- **Installing the ForgeCode VS Code extension:** the `vscode` command was removed. The extension is a separate product that looks for the `forge` program.
- **Approximate patch matching:** a patch that does not match the file exactly is rejected and the file stays unchanged.
- **The skill and command `github-pr-description`:** ask the agent to open a pull request, and put the rules of your project into its `AGENTS.md` or into [a skill of your own](customization.md#create-a-skill).
- **Settings:** `services_url`, `sem_search_top_k`, `max_sem_search_results`, `auto_install_vscode_extension`, `use_text_patch_fallback`, and `model` and `max_tokens` under `compact`, which had no effect in ForgeCode either. They are ignored if they are still in your configuration file or, for `compact`, in an agent.

## Roll back

If you ran `wissetty config migrate`, your ForgeCode directory still holds everything from before the copy. Restore the shell setup from the `.zshrc.bak.<date>` file and use `forge` again. Conversations you had in Wissetty stay in `~/.wissetty`.

## Troubleshoot migration

- **`config migrate` says that `~/.wissetty` already exists:** it never overwrites or merges. To copy again, first move that directory somewhere else.
- **Wissetty still uses another directory after the copy:** `WISSETTY_CONFIG` or `FORGE_CONFIG` is set and takes precedence. Remove it from your shell configuration.
- **`:` commands still start `forge`:** the ForgeCode plugin is still loaded in `.zshrc`, see [Switch the ZSH integration](#switch-the-zsh-integration).

For other problems see [Troubleshooting](troubleshooting.md), or report them in [GitHub issues](https://github.com/aigentist/wissetty/issues).
