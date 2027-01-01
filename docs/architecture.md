# Architecture

This page is for people who change the code of Wissetty. It shows where things are and which rules are easy to break. It names only what rarely changes; for details, search the code for the names. The rules for code and tests are in [AGENTS.md](../AGENTS.md).

Wissetty is a fork of ForgeCode, so the crates still start with `forge_`.

## Layers

An arrow means "depends on". Helper crates and some direct dependencies, such as `forge_repo` on `forge_infra`, are left out.

```mermaid
flowchart TB
    subgraph ui [User interfaces]
        direction LR
        main("<b>forge_main</b><br/>CLI, interactive mode")
        acp("<b>forge_acp</b><br/>agent for editors")
        main ~~~ acp
    end
    subgraph facade [Facade]
        direction LR
        api("<b>forge_api</b><br/>joins the layers")
    end
    subgraph impl [Implementations]
        direction LR
        services("<b>forge_services</b><br/>tools, permissions")
        repo("<b>forge_repo</b><br/>database, providers")
        infra("<b>forge_infra</b><br/>files, processes, HTTP")
        services ~~~ repo ~~~ infra
    end
    subgraph core [Core]
        direction LR
        app("<b>forge_app</b><br/>agent loop, traits") --> domain("<b>forge_domain</b><br/>types")
    end
    ui ==> facade ==> impl ==> core

    classDef blue fill:#dbeafe,stroke:#3b82f6,color:#1e3a8a,rx:8,ry:8
    classDef violet fill:#ede9fe,stroke:#8b5cf6,color:#4c1d95,rx:8,ry:8
    classDef green fill:#d1fae5,stroke:#10b981,color:#064e3b,rx:8,ry:8
    classDef amber fill:#fef3c7,stroke:#f59e0b,color:#78350f,rx:8,ry:8
    classDef band fill:#8b949e1a,stroke:#8b949e66,rx:12,ry:12
    class main,acp blue
    class api violet
    class services,repo,infra green
    class app,domain amber
    class ui,facade,impl,core band
```

`forge_app` defines what it needs as traits, in `services.rs` and `infra.rs`, and `forge_domain` the repositories, in `repo.rs`. The crates above implement them. So the agent loop reaches the database and the providers only through traits, and tests can replace both. The type `AppAPI` in `forge_api` shows how the real parts are put together.

## The path of a prompt

```mermaid
flowchart LR
    ui("<b>UI</b><br/>terminal or editor")
    app("<b>ForgeApp::chat</b><br/>prepares the request")
    orch("<b>Orchestrator::run</b><br/>agent loop")
    provider("<b>ProviderRouter</b><br/>calls the model")
    tools("<b>ToolRegistry::call</b><br/>runs a tool")

    ui -- "1" --> app
    app -- "2" --> orch
    orch <-- "3" --> provider
    orch <-- "4" --> tools
    orch -. "5" .-> ui
    provider ~~~ space[" "]

    classDef blue fill:#dbeafe,stroke:#3b82f6,color:#1e3a8a,rx:8,ry:8
    classDef green fill:#d1fae5,stroke:#10b981,color:#064e3b,rx:8,ry:8
    classDef amber fill:#fef3c7,stroke:#f59e0b,color:#78350f,rx:8,ry:8
    class ui blue
    class app,orch,tools amber
    class provider green
    style space fill:none,stroke:none
```

1. The UI sends a `ChatRequest` through `ForgeAPI`.
2. `ForgeApp::chat` runs the prompt hooks, loads the active agent with its model and tools, adds the system prompt and starts the loop in the background.
3. The loop saves the conversation, compacts it if needed and sends the `Context` to the model.
4. If the model calls tools, `ToolRegistry` runs the command hooks, checks the permissions and runs each tool. The results go into the next request, back at step 3.
5. During all of this, the UI gets a stream of `ChatResponse`. At the end, the loop saves the conversation, and sends `TaskComplete` when the task is complete.

A `:` prompt in the shell takes the same path: the shell plugin starts the `wissetty` binary. A subagent takes it from `ForgeApp::chat` on, started by `AgentExecutor`.

## Crates

| Crate | Content |
| --- | --- |
| `forge_main` | The binary: command line, interactive mode, setup of the shell plugins |
| `forge_acp` | The agent for editors over the Agent Client Protocol |
| `forge_api` | The facade for both UIs. It is a Rust trait, not an HTTP API |
| `forge_app` | The agent loop, tools, hooks, compaction and the traits of the other layers |
| `forge_domain` | Types such as `Conversation`, `Context`, `Agent` and `ToolCatalog` |
| `forge_services` | The services behind the traits, such as tools, permissions and MCP |
| `forge_repo` | Conversations in SQLite, skills, built-in agents **and the clients of the model providers** |
| `forge_infra` | Access to the system: files, processes, HTTP, MCP connections, login |
| `forge_config` | Settings, their defaults and environment variables |
| `forge_fs`, `forge_walker`, `forge_snaps` | Reading and writing files, walking directories, snapshots for undo |
| `forge_display`, `forge_markdown_stream`, `forge_select`, `forge_spinner` | Output and prompts in the terminal |
| `forge_eventsource`, `forge_eventsource_stream`, `forge_stream` | Streams, such as the answers of providers |
| `forge_json_repair` | Repairs the JSON that models write |
| `forge_template`, `forge_embed`, `forge_tool_macros` | Text for the model: elements, embedded templates, tool descriptions |
| `forge_tracker` | Log files on this computer. It sends nothing |
| `forge_ci` | Generates the workflows in `.github/workflows` and tests the documentation |
| `forge_test_kit` | Helpers for tests |

## Where to start a change

| Change | Start here |
| --- | --- |
| Add a provider with a known API format | `crates/forge_repo/src/provider/provider.json` |
| Change how a provider is called | `ProviderRouter` in `crates/forge_repo/src/provider/chat.rs` |
| Add or change a tool | [Tool guidelines](../crates/forge_domain/TOOL_GUIDELINES.md) |
| Change the agent loop | `crates/forge_app/src/orch.rs` |
| Change the system prompt | `crates/forge_repo/src/agents/` and `templates/` |
| Add a command of the interactive mode | `AppCommand` in `crates/forge_main/src/model.rs` |
| Add a `:` command of the shell | `lib/dispatcher.*` of each shell in [`shell-plugin/`](../shell-plugin/README.md) |
| Add a command or option of the CLI | `crates/forge_main/src/cli.rs` |
| Add a setting | `crates/forge_config/src/config.rs`, its default in `crates/forge_config/.wissetty.toml` |
| Add an experiment | `Experiment` in `crates/forge_domain/src/experiment.rs` |

To try a change, see [Try a development build](development.md).

## Rules that are easy to break

The compiler does not find these mistakes. The linked decisions give the reasons.

- **Keep changing data out of the system prompt.** The prompt cache of a provider needs an identical start of the request. This is why a conversation keeps its first file list ([0043](decisions/0043-2027-01-01-stable-file-list.md)).
- **Every tool call gets a result before the next message.** Providers expect it ([0028](decisions/0028-2026-12-30-messages-while-working.md)).
- **A command of the agent can use the terminal.** `sudo` asks for its password there, so by default Wissetty does not read keys while such a command runs ([0018](decisions/0018-2026-12-28-commands-keep-the-terminal.md)).
- **A hook never skips a permission rule,** and a hook of a project runs only after the user accepted it ([0021](decisions/0021-2026-12-29-command-hooks.md), [0023](decisions/0023-2026-12-29-hooks-change-commands.md)).
- **Old ForgeCode names keep working,** such as `FORGE_*` variables and `.forge` directories ([0001](decisions/0001-2026-12-25-forgecode-names.md)).
- **No telemetry** ([project rules](../CONTRIBUTING.md#project-rules)).

## Words with a special meaning

| Word | Meaning |
| --- | --- |
| Conversation | What is saved: the context, title and metrics of a session |
| Context | The request to the model: messages, tools and parameters. It is part of the conversation |
| Agent | A model with a system prompt and a set of tools, such as `wissetty`, `sage` or `muse` |
| Subagent | An agent that another agent starts for a task, with a conversation of its own |
| Fork | A subagent that starts with a copy of the context of its parent |
| Compaction | Replaces older messages with one summary when the context gets too long |
| Lifecycle hook | Rust code that runs at a point of the agent loop: `Hook` in `forge_domain`, handlers in `crates/forge_app/src/hooks/` |
| Command hook | A command of the user from `hooks.json`: `crates/forge_app/src/command_hooks.rs` |
