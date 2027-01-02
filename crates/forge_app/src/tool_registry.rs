use std::future::ready;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use console::style;
use forge_domain::{
    Agent, AgentId, AgentInput, CallHeader, CallKind, ChatResponse, ChatResponseContent,
    ConversationId, Environment, InputModality, McpConfig, Model, PermissionOperation, ServerName,
    SystemContext, TaskContext, TaskInput, TemplateConfig, TimeLimit, TitleFormat, ToolCallContext,
    ToolCallFull, ToolCatalog, ToolDefinition, ToolKind, ToolName, ToolOutput, ToolResult,
};
use forge_template::Element;
use futures::future::join_all;
use serde_json::{Map, Value, json};
use strum::IntoEnumIterator;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::agent_executor::{AgentExecutor, agent_title};
use crate::app::build_template_config;
use crate::call_display::{has_layout, show_error, show_failed_agent};
use crate::command_hooks::{ToolRun, call_with_hooks};
use crate::dto::ToolsOverview;
use crate::error::Error;
use crate::fmt::content::FormatContent;
use crate::mcp_executor::McpExecutor;
use crate::tool_executor::ToolExecutor;
use crate::utils::{format_display_path, single_line};
use crate::{
    AgentRegistry, EnvironmentInfra, McpConfigManager, McpService, McpWait, PolicyDecision,
    PolicyService, ProviderService, Services, ToolResolver,
};

/// Longest text of the arguments of an MCP tool call that is shown to the user.
const MAX_SHOWN_ARGUMENTS: usize = 200;

/// Asks the permission rules about an operation in restricted mode, and tells
/// the user when it is denied. Outside restricted mode everything is allowed.
///
/// Returns the output for the agent if the operation is denied. Must be called
/// before the timeout of a tool starts, so that a question never times out.
///
/// # Arguments
/// * `services` - Checks the rules
/// * `operation` - The operation that the agent asked for
/// * `changed` - The operation that runs instead, if a hook changed it
/// * `context` - Context of the call
///
/// # Errors
/// Returns an error if the configuration or the rules cannot be read.
async fn denied_output<S: PolicyService + EnvironmentInfra<Config = forge_config::ForgeConfig>>(
    services: &S,
    operation: Option<PermissionOperation>,
    changed: Option<PermissionOperation>,
    context: &ToolCallContext,
) -> anyhow::Result<Option<ToolOutput>> {
    let Some(operation) = operation else {
        return Ok(None);
    };
    if !services.get_config()?.restricted {
        return Ok(None);
    }

    let decision = services
        .check_operation_permission(&operation, changed.as_ref())
        .await?;
    denied_decision_output(services, decision, context).await
}

/// Protects the files of Wissetty in restricted mode from a change that the
/// permission rules do not cover. Works like [`denied_output`] otherwise.
///
/// # Arguments
/// * `services` - Checks the change
/// * `operation` - The change that runs
/// * `context` - Context of the call
///
/// # Errors
/// Returns an error if the configuration cannot be read or the user cannot be
/// asked.
async fn denied_uncovered_output<
    S: PolicyService + EnvironmentInfra<Config = forge_config::ForgeConfig>,
>(
    services: &S,
    operation: Option<PermissionOperation>,
    context: &ToolCallContext,
) -> anyhow::Result<Option<ToolOutput>> {
    let Some(operation) = operation else {
        return Ok(None);
    };
    if !services.get_config()?.restricted {
        return Ok(None);
    }
    let decision = services.check_uncovered_change(&operation).await?;
    denied_decision_output(services, decision, context).await
}

/// Tells the user about a decision. Returns the output for the agent if the
/// operation is denied.
async fn denied_decision_output<S: EnvironmentInfra>(
    services: &S,
    decision: PolicyDecision,
    context: &ToolCallContext,
) -> anyhow::Result<Option<ToolOutput>> {
    // Tell the user when the policy file was created or changed
    if let Some(policy_path) = decision.path {
        let cwd = services.get_environment().cwd;
        context
            .send_tool_input(
                TitleFormat::debug("Permissions Update")
                    .sub_title(format_display_path(policy_path.as_path(), &cwd)),
            )
            .await?;
    }
    if decision.allowed {
        return Ok(None);
    }

    let mut title = TitleFormat::error("Permission Denied");
    if let Some(reason) = &decision.reason {
        title = title.sub_title(reason);
    }
    context.send(title).await?;
    let reason = decision
        .reason
        .as_deref()
        .unwrap_or("User has denied the permission to execute this tool");
    Ok(Some(ToolOutput::text(
        Element::new("permission_denied").cdata(reason),
    )))
}

/// Returns the operation the permission rules check for an MCP tool call. The
/// name has the form `mcp_{server}_tool_{tool}`, also when the model used
/// `mcp__{server}__{tool}`, so one rule covers both.
fn mcp_operation(name: &ToolName, cwd: PathBuf) -> PermissionOperation {
    let tool = name.to_legacy_mcp_name().unwrap_or_else(|| name.clone());
    PermissionOperation::Mcp { tool: tool.into_string(), cwd }
}

fn describe_arguments(input: &ToolCallFull) -> String {
    let arguments = input.arguments.clone().normalize().into_string();
    let mut shown: String = arguments.chars().take(MAX_SHOWN_ARGUMENTS).collect();
    if shown.len() < arguments.len() {
        shown.push('…');
    }
    shown
}

pub(crate) fn mcp_title(input: &ToolCallFull, has_arguments: bool) -> TitleFormat {
    let mut header = CallHeader::new(CallKind::Mcp, input.name.as_str());
    let mut title = input.name.to_string();
    if has_arguments {
        let arguments = describe_arguments(input);
        title = format!("{title} {arguments}");
        header = header.parameters(arguments);
    }
    TitleFormat::info("MCP").sub_title(title).header(header)
}

/// Returns the time limit for calls to an MCP server: its own one, or
/// `default`.
fn mcp_call_limit(config: &McpConfig, server: &ServerName, default: Duration) -> Duration {
    let server = config.mcp_servers.get(server);
    server.and_then(|s| s.call_timeout()).unwrap_or(default)
}

/// Returns the time limit for a call of a built-in tool: `default`, or none
/// for a question, because the user may need any time to answer, and for a
/// worktree, because stopping git would leave a half-made directory.
fn tool_call_limit(tool: &ToolCatalog, default: Duration) -> Option<Duration> {
    (!matches!(tool, ToolCatalog::AskUser(_) | ToolCatalog::Worktree(_))).then_some(default)
}

/// Removes the definitions of the experimental tools that are turned off.
fn retain_enabled_tools(tools: &mut Vec<ToolDefinition>, config: &forge_config::ForgeConfig) {
    tools.retain(|tool| {
        (config.ask_user || tool.name != ToolKind::AskUser.name())
            && (config.agent_worktree || tool.name != ToolKind::Worktree.name())
    });
}

/// Runs a tool call and stops it when its time limit is over, if it has one.
/// The limit counts from the end of `started`, and what that returns is told
/// that the limit is over before the call is dropped.
async fn call_with_timeout(
    tool_name: &ToolName,
    limit: Option<Duration>,
    started: impl Future<Output = TimeLimit>,
    call: impl Future<Output = anyhow::Result<ToolOutput>>,
) -> anyhow::Result<ToolOutput> {
    let Some(limit) = limit else {
        return call.await;
    };
    let mut call = pin!(call);
    let time_limit = tokio::select! {
        biased;
        time_limit = started => time_limit,
        output = &mut call => return output,
    };
    // Unlike `sleep` in a `select!`, this also stops a call that never rests
    timeout(limit, call.as_mut())
        .await
        .inspect_err(|_| time_limit.end())
        .context(Error::CallTimeout { timeout: limit.as_secs(), tool_name: tool_name.clone() })?
}

/// Runs the tasks of one call in parallel and combines their outputs in the
/// order of the tasks. A task that fails does not discard the others, so the
/// call is an error only if no task succeeded.
///
/// # Arguments
/// * `tasks` - The tasks of the call
/// * `run` - Starts a subagent for a task
async fn run_tasks<F: Future<Output = anyhow::Result<ToolOutput>>>(
    tasks: Vec<String>,
    run: impl Fn(String) -> F,
) -> ToolOutput {
    let outputs = join_all(tasks.into_iter().map(|task| {
        let result = run(task.clone());
        async move {
            result
                .await
                .unwrap_or_else(|err| ToolOutput::failed_task(&task, &err))
        }
    }))
    .await;
    let all_failed = outputs.iter().all(|output| output.is_error);
    let mut output = ToolOutput::from(outputs.into_iter());
    output.is_error &= all_failed;
    output
}

/// Removes the parameter `context` from the schema of the `task` tool.
fn hide_task_context(definition: &mut ToolDefinition) {
    let schema = &mut definition.input_schema;
    for (parent, key) in [("/properties", "context"), ("/$defs", "TaskContext")] {
        if let Some(Value::Object(object)) = schema.pointer_mut(parent) {
            // Keeps the order of the others, which the model sees
            object.shift_remove(key);
        }
    }
    if schema.get("$defs") == Some(&json!({})) {
        schema.remove("$defs");
    }
}

/// Returns the context a fork starts with.
///
/// # Errors
/// Fails when the input asks for something a fork cannot do, or when the
/// conversation cannot be forked.
fn fork_source(
    enabled: bool,
    agent: &Agent,
    input: &TaskInput,
    context: &ToolCallContext,
) -> Result<Arc<forge_domain::Context>, Error> {
    if !enabled {
        return Err(Error::ForkDisabled);
    }
    if input.session_id.is_some() {
        return Err(Error::ForkWithSession);
    }
    if AgentId::new(&input.agent_id) != agent.id {
        return Err(Error::ForkWithOtherAgent {
            agent: agent.id.clone(),
            requested: input.agent_id.clone(),
        });
    }
    context.get_fork_context().ok_or(Error::ForkInSubagent)
}

/// Returns the session that a call continues. An empty text counts as none,
/// because some models fill every optional field.
///
/// # Errors
/// Fails when the ID has a wrong format.
fn resumed_session(session_id: Option<&str>) -> Result<Option<ConversationId>, Error> {
    session_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| {
            ConversationId::parse(id).map_err(|_| Error::SessionIdInvalid { id: id.to_string() })
        })
        .transpose()
}

pub struct ToolRegistry<S> {
    tool_executor: ToolExecutor<S>,
    agent_executor: AgentExecutor<S>,
    mcp_executor: McpExecutor<S>,
    services: Arc<S>,
}

impl<S: Services + EnvironmentInfra<Config = forge_config::ForgeConfig>> ToolRegistry<S> {
    pub fn new(services: Arc<S>) -> Self {
        Self {
            services: services.clone(),
            tool_executor: ToolExecutor::new(services.clone()),
            agent_executor: AgentExecutor::new(services.clone()),
            mcp_executor: McpExecutor::new(services.clone()),
        }
    }

    /// Returns the time limit for tools that have no limit of their own.
    fn tool_timeout(&self) -> anyhow::Result<Duration> {
        Ok(Duration::from_secs(
            self.services.get_config()?.tool_timeout_secs,
        ))
    }

    async fn show_task(
        &self,
        context: &ToolCallContext,
        name: &str,
        task: impl Future<Output = anyhow::Result<ToolOutput>>,
    ) -> anyhow::Result<ToolOutput> {
        let result = task.await;
        if let Err(error) = &result
            && has_layout(&*self.services)
        {
            show_failed_agent(context, name, error).await;
        }
        result
    }

    /// Checks the permission rules and runs a tool call, or the one that a hook
    /// put in its place.
    async fn call_inner(
        &self,
        agent: &Agent,
        input: ToolCallFull,
        changed: Option<ToolCallFull>,
        context: &ToolCallContext,
    ) -> anyhow::Result<ToolRun> {
        let arguments = &changed.as_ref().unwrap_or(&input).arguments;
        tracing::info!(tool_name = %input.name, arguments = %arguments.clone().into_string(), "Executing tool call");
        let tool_name = input.name.clone();

        // First, try to call a Forge tool
        if ToolCatalog::contains(&input.name) {
            let tool_input: ToolCatalog = ToolCatalog::try_from(input)?;

            // Special handling for Task tool - delegate to AgentExecutor
            if let ToolCatalog::Task(task_input) = tool_input {
                let executor = self.agent_executor.clone();
                if task_input.context == TaskContext::Fork {
                    let enabled = self.services.get_config()?.fork_subagent;
                    let source = fork_source(enabled, agent, &task_input, context)?;
                    let name = agent_title(&agent.id, "Fork");
                    let output = run_tasks(task_input.tasks, |task| {
                        let fork = executor.fork(agent, task, context, &source);
                        self.show_task(context, &name, fork)
                    })
                    .await;
                    return Ok(ToolRun::Executed(output));
                }
                let agent_id = executor.callable_agent(agent, &task_input.agent_id).await?;
                let conversation_id = resumed_session(task_input.session_id.as_deref())?;
                // NOTE: Agents should not timeout
                let name = agent_title(&agent_id, "Agent");
                let output = run_tasks(task_input.tasks, |task| {
                    let run = executor.execute(agent_id.clone(), task, context, conversation_id);
                    self.show_task(context, &name, run)
                })
                .await;
                return Ok(ToolRun::Executed(output));
            }

            let changed = changed.map(ToolCatalog::try_from).transpose()?;
            let session_env = self.services.get_environment();
            let in_worktree = context.active_worktree()?.is_some()
                && !matches!(tool_input, ToolCatalog::Worktree(_));
            let (env, tool_input, changed) = if in_worktree {
                let env = context.working_environment(session_env)?;
                let tool_input = tool_input.resolve_paths(&env.cwd);
                let changed = changed.map(|changed| changed.resolve_paths(&env.cwd));
                (env, tool_input, changed)
            } else {
                (session_env, tool_input, changed)
            };
            let operation = tool_input.to_policy_operation(env.cwd.clone());
            let changed_operation = changed
                .as_ref()
                .and_then(|changed| changed.to_policy_operation(env.cwd.clone()));
            let tool_input = changed.unwrap_or(tool_input);
            let uncovered = tool_input.to_uncovered_change(env.cwd.clone());
            // Before the permission check, so that the user is not asked about
            // a call that is refused anyway
            if let Err(error) = self.tool_executor.check_worktree(&tool_input, context) {
                // The new layout shows the error of every failed call
                if !has_layout(&*self.services) {
                    let reason = single_line(&error.to_string());
                    context
                        .send(TitleFormat::error("Refused").sub_title(reason))
                        .await?;
                }
                return Err(error);
            }

            if let Some(content) = tool_input.to_content(&env) {
                context.send(content).await?;
            }
            // The text input of a question opens an alternate screen, where a
            // question that is printed too late would be lost. In the new
            // layout the output of a command must stand below its title.
            let must_follow_title = match tool_input {
                ToolCatalog::AskUser(_) => true,
                ToolCatalog::Shell(_) => {
                    has_layout(&*self.services) && !context.runs_commands_detached()
                }
                _ => false,
            };
            if must_follow_title {
                context
                    .announce_after_title(ToolCallFull::new(tool_name.clone()))
                    .await?;
            }

            if let Some(output) =
                denied_output(&*self.services, operation, changed_operation, context).await?
            {
                return Ok(ToolRun::Denied(output));
            }
            if let Some(output) =
                denied_uncovered_output(&*self.services, uncovered, context).await?
            {
                return Ok(ToolRun::Denied(output));
            }
            // The UI has removed its footer for the question about the
            // permission and can show it again
            if matches!(tool_input, ToolCatalog::Shell(_))
                && context.runs_commands_detached()
                && self.services.get_config()?.restricted
            {
                context
                    .announce_after_title(ToolCallFull::new(tool_name.clone()))
                    .await?;
            }

            // Validate tool modality support before execution
            // Only look up the model when modality validation is needed.
            if matches!(&tool_input, ToolCatalog::Read(input) if Self::has_image_extension(&input.file_path))
            {
                let model = self.model_of(agent).await;
                Self::validate_tool_modality(&tool_input, model.as_ref())?;
            }

            let limit = tool_call_limit(&tool_input, self.tool_timeout()?);
            let (started, has_started) = oneshot::channel();
            // Only a command in the terminal waits for others. For every other
            // call the sender is dropped here, so the limit counts at once.
            let is_queued =
                matches!(tool_input, ToolCatalog::Shell(_)) && !context.runs_commands_detached();
            let started = is_queued.then_some(started);
            let has_started = async { has_started.await.unwrap_or_default() };
            let call = self
                .tool_executor
                .execute(agent, tool_input, context, started);
            let output = call_with_timeout(&tool_name, limit, has_started, call).await?;
            Ok(ToolRun::Executed(output))
        } else if self
            .agent_executor
            .contains_tool(agent, &input.name)
            .await?
        {
            // Handle agent delegation tool calls
            let executor = self.agent_executor.clone();
            let agent_id = executor.callable_agent(agent, input.name.as_str()).await?;
            let agent_input = AgentInput::try_from(&input)?;
            let conversation_id = resumed_session(agent_input.session_id.as_deref())?;
            // NOTE: Agents should not timeout
            let name = agent_title(&agent_id, "Agent");
            let output = run_tasks(agent_input.tasks, |task| {
                let run = executor.execute(agent_id.clone(), task, context, conversation_id);
                self.show_task(context, &name, run)
            })
            .await;
            Ok(ToolRun::Executed(output))
        } else if let Some(server) = self.mcp_executor.find_server(&input.name).await? {
            // The arguments are shown only in restricted mode, where the user
            // may have to decide about the call
            let has_arguments = self.services.get_config()?.restricted;
            context
                .send_tool_input(mcp_title(&input, has_arguments))
                .await?;

            let operation = mcp_operation(&input.name, self.services.get_environment().cwd);
            if let Some(output) =
                denied_output(&*self.services, Some(operation), None, context).await?
            {
                return Ok(ToolRun::Denied(output));
            }

            let config = self.services.read_trusted_mcp_config().await?;
            let limit = mcp_call_limit(&config, &server, self.tool_timeout()?);
            let call = self.mcp_executor.execute(&server, input);
            let started = ready(TimeLimit::default());
            let output = call_with_timeout(&tool_name, Some(limit), started, call).await?;
            let text = output
                .values
                .iter()
                .filter_map(|output| output.as_str())
                .fold(String::new(), |mut a, b| {
                    a.push('\n');
                    a.push_str(b);
                    a
                });
            if !text.trim().is_empty() {
                let text = style(text).cyan().dim().to_string();
                context
                    .send(ChatResponse::TaskMessage {
                        content: ChatResponseContent::ToolOutput(text),
                    })
                    .await?;
            }
            Ok(ToolRun::Executed(output))
        } else {
            Err(Error::NotFound(input.name).into())
        }
    }

    /// Runs a tool call and the command hooks around it.
    ///
    /// # Arguments
    ///
    /// * `agent` - Agent that calls the tool
    /// * `context` - Context of the call
    /// * `call` - The tool call
    pub async fn call(
        &self,
        agent: &Agent,
        context: &ToolCallContext,
        call: ToolCallFull,
    ) -> ToolResult {
        // A call that is not allowed fails without running a hook
        if let Err(err) = Self::validate_tool_call(agent, &call.name) {
            let err = err.into();
            if has_layout(&*self.services) {
                show_error(context, &call, &err).await;
            }
            return ToolResult::from(call).failure(err);
        }
        let run = async |changed: Option<ToolCallFull>| {
            self.call_inner(agent, call.clone(), changed, context).await
        };
        call_with_hooks(&*self.services, agent, context, &call, run).await
    }

    /// Returns the tools for a chat. Tools of MCP servers that are still
    /// connecting after a short wait are missing.
    ///
    /// # Arguments
    /// * `agent` - Agent that gets the tools. They contain only the agents that
    ///   it can call.
    /// * `model` - Model of the agent, if it is known. The descriptions depend
    ///   on it.
    ///
    /// # Errors
    /// Returns an error if the tools, agents or settings can't be read.
    pub async fn list(
        &self,
        agent: &Agent,
        model: Option<Model>,
    ) -> anyhow::Result<Vec<ToolDefinition>> {
        let overview = self.overview(McpWait::Briefly, Some(agent), model).await?;
        Ok(overview.into())
    }

    /// Returns the model of an agent from the model list of its provider, or
    /// `None` if the list cannot be read or does not have the model.
    async fn model_of(&self, agent: &Agent) -> Option<Model> {
        let provider = self
            .services
            .get_provider(agent.provider.clone())
            .await
            .ok()?;
        let models = self.services.models(provider).await.ok()?;
        models.iter().find(|m| m.id == agent.model).cloned()
    }

    async fn active_agent(&self) -> Option<Agent> {
        let agent_id = self.services.get_active_agent_id().await.ok()??;
        self.services.get_agent(&agent_id).await.ok()?
    }

    /// Returns all tools by their origin, described for an agent. Waits until
    /// every MCP server is connected or has failed.
    ///
    /// # Arguments
    /// * `agent_id` - The agent, or nothing for the active one. Without a known
    ///   agent the tools contain all shared agents.
    ///
    /// # Errors
    /// Returns an error if the tools, agents or settings can't be read.
    pub async fn tools_overview(&self, agent_id: Option<AgentId>) -> anyhow::Result<ToolsOverview> {
        let agent = match agent_id {
            Some(agent_id) => self.services.get_agent(&agent_id).await?,
            None => self.active_agent().await,
        };
        let model = match &agent {
            Some(agent) => self.model_of(agent).await,
            None => None,
        };
        self.overview(McpWait::All, agent.as_ref(), model).await
    }

    /// Returns agents as the description of the `task` tool shows them to
    /// their caller: with the name that it uses, and without the names of
    /// their own private agents, which it cannot call.
    async fn described_agents(&self, agents: Vec<Agent>) -> anyhow::Result<Vec<Agent>> {
        let mut described = Vec::with_capacity(agents.len());
        for mut agent in agents {
            let callable = self.services.get_callable_agents(&agent).await?;
            if let Some(tools) = &mut agent.tools {
                tools.retain(|tool| {
                    !callable.iter().any(|other| {
                        other.parent.as_ref() == Some(&agent.id) && other.name() == tool.as_str()
                    })
                });
            }
            agent.id = AgentId::new(agent.name());
            described.push(agent);
        }
        Ok(described)
    }

    async fn overview(
        &self,
        wait: McpWait,
        caller: Option<&Agent>,
        model: Option<Model>,
    ) -> anyhow::Result<ToolsOverview> {
        let mcp_tools = self.services.get_mcp_servers(wait).await?;
        let mut agents = match caller {
            Some(caller) => self.services.get_callable_agents(caller).await?,
            None => self.services.get_agents().await?,
        };
        let agent_tools = agents
            .iter()
            .cloned()
            .map(ToolDefinition::from)
            .collect::<Vec<_>>();

        let environment = self.services.get_environment();

        // Build TemplateConfig from ForgeConfig for tool description templates
        let config = self.services.get_config()?;

        // Filter out research subagents from task tool description when
        // disabled, unless the caller names them itself
        if !config.research_subagent {
            let named = caller.and_then(|caller| caller.agents.as_ref());
            agents.retain(|agent| {
                let id = agent.id.as_str();
                (id != "sage" && id != "agent")
                    || named.is_some_and(|named| named.contains(&agent.id))
            });
        }
        let agents = self.described_agents(agents).await?;

        let template_config = build_template_config(&config);

        let mut system_tools =
            Self::get_system_tools(&environment, model, agents, &template_config);
        retain_enabled_tools(&mut system_tools, &config);

        Ok(ToolsOverview::new()
            .system(system_tools)
            .agents(agent_tools)
            .mcp(mcp_tools))
    }
}

impl<S> ToolRegistry<S> {
    fn get_system_tools(
        env: &Environment,
        model: Option<Model>,
        agents: Vec<forge_domain::Agent>,
        template_config: &TemplateConfig,
    ) -> Vec<ToolDefinition> {
        use crate::TemplateEngine;

        let handlebars = TemplateEngine::handlebar_instance();
        let mut agents = agents;
        agents.sort_by(|left, right| left.id.as_str().cmp(right.id.as_str()));

        // Build tool_names map from all available tools
        let tool_names: Map<String, Value> = ToolCatalog::iter()
            .map(|tool| {
                let def = tool.definition();
                (def.name.to_string(), json!(def.name.to_string()))
            })
            .collect();

        // Create template data with environment nested under "env"
        let ctx = SystemContext {
            env: Some(env.clone()),
            text_only_model: model.as_ref().is_some_and(Model::is_text_only),
            model,
            tool_names,
            agents,
            config: Some(template_config.clone()),
            ..Default::default()
        };

        ToolCatalog::iter()
            .map(|tool| {
                let mut def = tool.definition();
                // Render template variables in description
                if let Ok(rendered) = handlebars.render_template(&def.description, &ctx) {
                    def.description = rendered;
                }
                if !template_config.fork_subagent && def.name == ToolKind::Task.name() {
                    hide_task_context(&mut def);
                }
                def
            })
            .collect::<Vec<_>>()
    }

    /// Validates if a tool is supported by both the agent and the system.
    ///
    /// # Validation Process
    /// Verifies the tool is supported by the agent specified in the context
    fn validate_tool_call(agent: &Agent, tool_name: &ToolName) -> Result<(), Error> {
        // Check if tool matches any pattern (supports globs like "mcp_*")
        let matches = ToolResolver::is_allowed(agent, tool_name);
        if !matches {
            tracing::error!(tool_name = %tool_name, "No tool with name");
            let supported_tools = agent
                .tools
                .iter()
                .flatten()
                .map(|t| t.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Error::NotAllowed { name: tool_name.clone(), supported_tools });
        }
        Ok(())
    }

    /// Checks if a file path has an image extension.
    /// This is a lightweight check that doesn't require reading the file.
    fn has_image_extension(path: &str) -> bool {
        const IMAGE_EXTENSIONS: &[&str] = &[
            ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".svg", ".pdf",
        ];

        let path_lower = path.to_lowercase();
        IMAGE_EXTENSIONS.iter().any(|ext| path_lower.ends_with(ext))
    }

    /// Refuses a tool call that returns an image when the model of the caller
    /// is known to accept only text. Only the `read` tool can require the image
    /// modality. A model that is missing or has no known modalities is allowed.
    ///
    /// # Errors
    /// Returns `Error::UnsupportedModality` for an image and a text-only model.
    fn validate_tool_modality(
        tool_input: &ToolCatalog,
        model: Option<&Model>,
    ) -> Result<(), Error> {
        if let ToolCatalog::Read(input) = tool_input
            && Self::has_image_extension(&input.file_path)
            && let Some(model) = model.filter(|model| model.is_text_only())
        {
            let supported_modalities = model
                .input_modalities
                .iter()
                .map(|modality| match modality {
                    InputModality::Text => "text",
                    InputModality::Image => "image",
                })
                .collect::<Vec<_>>()
                .join(", ");

            return Err(Error::UnsupportedModality {
                tool_name: ToolKind::Read.name(),
                required_modality: "image".to_string(),
                supported_modalities,
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::ready;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use fake::{Fake, Faker};
    use forge_config::ForgeConfig;
    use forge_domain::{
        Agent, AgentId, AgentThread, CallHeader, CallKind, ConfigOperation, ConversationId,
        Environment, InputModality, McpConfig, ModelId, PermissionOperation, ProviderId, TaskInput,
        TemplateConfig, ThreadId, TimeLimit, ToolCallArguments, ToolCallContext, ToolCallFull,
        ToolCatalog, ToolName, ToolOutput,
    };
    use forge_template::Element;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use crate::app::build_template_config;
    use crate::error::Error;
    use crate::test_services::{Parts, TestServices};
    use crate::tool_registry::{
        ToolRegistry, call_with_timeout, create_test_agents, create_test_model, denied_output,
        denied_uncovered_output, fork_source, mcp_call_limit, mcp_operation, mcp_title,
        resumed_session, retain_enabled_tools, tool_call_limit,
    };
    use crate::{EnvironmentInfra, PolicyDecision, PolicyService};

    fn fork_error(enabled: bool, input: TaskInput, context: &ToolCallContext) -> Option<String> {
        let agent = Agent::new(
            AgentId::new("wissetty"),
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        );
        fork_source(enabled, &agent, &input, context)
            .err()
            .map(|error| error.to_string())
    }

    #[test]
    fn test_fork_source_refuses_what_a_fork_cannot_do() {
        let main = ToolCallContext::new(Default::default())
            .fork_context(Some(Arc::new(forge_domain::Context::default())));
        let subagent = ToolCallContext::new(Default::default());
        let own = TaskInput { agent_id: "wissetty".to_string(), ..Default::default() };
        let other = TaskInput { agent_id: "muse".to_string(), ..Default::default() };
        let resumed = TaskInput { session_id: Some("id".to_string()), ..own.clone() };

        let actual = [
            fork_error(true, own.clone(), &main),
            fork_error(false, own.clone(), &main),
            fork_error(true, resumed, &main),
            fork_error(true, other, &main),
            fork_error(true, own, &subagent),
        ];

        let expected = [
            None,
            Some(Error::ForkDisabled.to_string()),
            Some(Error::ForkWithSession.to_string()),
            Some(
                Error::ForkWithOtherAgent {
                    agent: AgentId::new("wissetty"),
                    requested: "muse".to_string(),
                }
                .to_string(),
            ),
            Some(Error::ForkInSubagent.to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_resumed_session_accepts_only_an_id() {
        let id = ConversationId::generate();
        let padded = format!(" {id}\n");
        let fixture = [None, Some(""), Some(" "), Some(&padded), Some("look")];

        let actual = fixture.map(|id| resumed_session(id).map_err(|error| error.to_string()));

        let invalid = Error::SessionIdInvalid { id: "look".to_string() };
        let expected = [
            Ok(None),
            Ok(None),
            Ok(None),
            Ok(Some(id)),
            Err(invalid.to_string()),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_call_limit_of_a_server() {
        let fixture: McpConfig = serde_json::from_value(serde_json::json!({
            "mcpServers": {
                "own": { "command": "a", "timeout": 5 },
                "zero": { "command": "a", "timeout": 0 },
                "unset": { "command": "a" }
            }
        }))
        .unwrap();
        let default = Duration::from_secs(300);

        let actual = ["own", "zero", "unset"]
            .map(|name| mcp_call_limit(&fixture, &name.to_string().into(), default).as_secs());

        let expected = [5, 300, 300];
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_call_with_timeout_names_the_limit() {
        let fixture = std::future::pending();

        let actual = call_with_timeout(
            &ToolName::new("slow"),
            Some(Duration::from_secs(5)),
            ready(TimeLimit::default()),
            fixture,
        )
        .await
        .unwrap_err()
        .to_string();

        let expected = "Tool 'slow' timed out after 5 seconds";
        assert_eq!(actual, expected);
    }

    /// Notes whether the time limit is over when a call is dropped.
    struct DroppedCall {
        time_limit: TimeLimit,
        was_over: Arc<Mutex<Option<bool>>>,
    }

    impl Drop for DroppedCall {
        fn drop(&mut self) {
            *self.was_over.lock().unwrap() = Some(self.time_limit.is_over());
        }
    }

    /// Runs a call with a limit of 5 seconds and stops waiting for it after
    /// `patience` seconds.
    async fn limit_was_over(call_time: u64, patience: u64) -> Option<bool> {
        let time_limit = TimeLimit::default();
        let was_over = Arc::new(Mutex::new(None));
        let dropped = DroppedCall { time_limit: time_limit.clone(), was_over: was_over.clone() };
        let call = async move {
            let _dropped = dropped;
            tokio::time::sleep(Duration::from_secs(call_time)).await;
            Ok(ToolOutput::text("done"))
        };
        let name = ToolName::new("shell");
        let limit = Some(Duration::from_secs(5));

        let call = call_with_timeout(&name, limit, ready(time_limit), call);
        let _ = tokio::time::timeout(Duration::from_secs(patience), call).await;

        *was_over.lock().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn test_dropped_call_knows_whether_the_time_limit_is_over() {
        let fixture = [(4, 60), (60, 3), (60, 60)];

        let mut actual = Vec::new();
        for (call_time, patience) in fixture {
            actual.push(limit_was_over(call_time, patience).await);
        }

        let expected = vec![Some(false), Some(false), Some(true)];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_time_limit_stops_a_call_that_never_rests() {
        let fixture = async {
            loop {
                tokio::task::consume_budget().await;
            }
        };

        let actual = call_with_timeout(
            &ToolName::new("shell"),
            Some(Duration::from_millis(20)),
            ready(TimeLimit::default()),
            fixture,
        )
        .await
        .is_err();

        assert!(actual);
    }

    fn agent_with_model(id: &str, model: &str) -> Agent {
        Agent::new(AgentId::new(id), ProviderId::ANTHROPIC, ModelId::new(model))
            .tools(vec![ToolName::new("read")])
    }

    /// Calls `shell` with a time limit of 5 seconds. Returns the error, if any.
    async fn shell_error(wait: u64, time: u64, context: ToolCallContext) -> Option<String> {
        let agent = Agent::new(
            AgentId::new("wissetty"),
            ProviderId::ANTHROPIC,
            ModelId::new("test-model"),
        )
        .tools(vec![ToolName::new("shell")]);
        let services = Parts::default()
            .config(ForgeConfig::default().tool_timeout_secs(5u64))
            .command_wait(Duration::from_secs(wait))
            .command_time(Duration::from_secs(time));
        let call = ToolCallFull::new("shell").arguments(json!({"command": "ls"}));

        let result = ToolRegistry::new(Arc::new(TestServices::new(services)))
            .call(&agent, &context, call)
            .await;

        result
            .is_error()
            .then(|| result.output.as_str().unwrap_or_default().to_string())
    }

    #[tokio::test(start_paused = true)]
    async fn test_time_limit_of_a_command_does_not_count_the_wait() {
        let fixture = ToolCallContext::new(Default::default());

        let actual = [
            shell_error(60, 4, fixture.clone()).await,
            shell_error(60, 6, fixture.clone()).await,
            shell_error(0, 6, fixture).await,
        ]
        .map(|error| error.map(|error| error.contains("Tool 'shell' timed out after 5 seconds")));

        let expected = [None, Some(true), Some(true)];
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_time_limit_of_a_detached_command_counts_at_once() {
        let fixture = ToolCallContext::new(Default::default())
            .for_thread(Some(AgentThread::new(ThreadId::generate())))
            .subagent_level(1);

        let actual = [
            shell_error(0, 4, fixture.clone()).await,
            shell_error(0, 6, fixture).await,
        ]
        .map(|error| error.map(|error| error.contains("Tool 'shell' timed out after 5 seconds")));

        let expected = [None, Some(true)];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_model_of_the_caller_decides_about_images() {
        let text = agent_with_model("text", "text-model");
        let vision = agent_with_model("vision", "vision-model");
        let fixture = [(&text, &vision), (&vision, &text)];

        let mut actual = Vec::new();
        for (active, caller) in fixture {
            let services = Parts::default()
                .config(ForgeConfig::default().tool_timeout_secs(5u64))
                .agents(vec![text.clone(), vision.clone()])
                .active_agent(active.id.clone())
                .models(vec![
                    create_test_model("text-model", vec![InputModality::Text]),
                    create_test_model(
                        "vision-model",
                        vec![InputModality::Text, InputModality::Image],
                    ),
                ]);
            let call = ToolCallFull::new("read").arguments(json!({"file_path": "/project/a.png"}));
            let context = ToolCallContext::new(Default::default());
            let result = ToolRegistry::new(Arc::new(TestServices::new(services)))
                .call(caller, &context, call)
                .await;
            actual.push(result.is_error());
        }

        let expected = vec![false, true];
        assert_eq!(actual, expected);
    }

    /// Answers every permission check with `allowed` and records it.
    struct MockPolicy {
        restricted: bool,
        allowed: bool,
        checked: Mutex<Vec<PermissionOperation>>,
    }

    impl MockPolicy {
        fn new(restricted: bool, allowed: bool) -> Self {
            Self { restricted, allowed, checked: Default::default() }
        }
    }

    #[async_trait::async_trait]
    impl PolicyService for MockPolicy {
        async fn check_operation_permission(
            &self,
            operation: &PermissionOperation,
            _changed: Option<&PermissionOperation>,
        ) -> anyhow::Result<PolicyDecision> {
            self.checked.lock().unwrap().push(operation.clone());
            Ok(PolicyDecision::default().allowed(self.allowed))
        }

        async fn check_uncovered_change(
            &self,
            operation: &PermissionOperation,
        ) -> anyhow::Result<PolicyDecision> {
            self.checked.lock().unwrap().push(operation.clone());
            Ok(PolicyDecision::default()
                .allowed(self.allowed)
                .reason("Protected"))
        }

        async fn list_policies(&self) -> anyhow::Result<Option<forge_domain::PolicyConfig>> {
            unimplemented!()
        }

        async fn create_policies_file(&self) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn remove_policy(&self, _policy: &forge_domain::Policy) -> anyhow::Result<bool> {
            unimplemented!()
        }
    }

    impl EnvironmentInfra for MockPolicy {
        type Config = ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            None
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            BTreeMap::new()
        }

        fn get_environment(&self) -> Environment {
            Faker.fake()
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            Ok(ForgeConfig { restricted: self.restricted, ..Default::default() })
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_mcp_call_is_checked_only_in_restricted_mode() {
        let operation = mcp_operation(&ToolName::new("mcp__github__search"), PathBuf::from("/p"));

        let mut actual = vec![];
        for (restricted, allowed) in [(false, false), (true, false), (true, true)] {
            let fixture = MockPolicy::new(restricted, allowed);
            let output = denied_output(
                &fixture,
                Some(operation.clone()),
                None,
                &ToolCallContext::new(Default::default()),
            )
            .await
            .unwrap();
            actual.push((output.is_some(), fixture.checked.into_inner().unwrap()));
        }

        let checked = PermissionOperation::Mcp {
            tool: "mcp_github_tool_search".to_string(),
            cwd: PathBuf::from("/p"),
        };
        let expected = vec![
            (false, vec![]),
            (true, vec![checked.clone()]),
            (false, vec![checked]),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_uncovered_change_is_checked_only_in_restricted_mode() {
        let operation = PermissionOperation::Write {
            path: PathBuf::from("/p/a"),
            cwd: PathBuf::from("/p"),
            message: "Undo".to_string(),
        };

        let mut actual = vec![];
        for (restricted, allowed) in [(false, false), (true, false), (true, true)] {
            let fixture = MockPolicy::new(restricted, allowed);
            let output = denied_uncovered_output(
                &fixture,
                Some(operation.clone()),
                &ToolCallContext::new(Default::default()),
            )
            .await
            .unwrap();
            actual.push((output, fixture.checked.into_inner().unwrap()));
        }

        let denied = ToolOutput::text(Element::new("permission_denied").cdata("Protected"));
        let expected = vec![
            (None, vec![]),
            (Some(denied), vec![operation.clone()]),
            (None, vec![operation]),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_mcp_title_shortens_the_arguments_and_shows_them_only_when_asked() {
        let fixture = ToolCallFull::new("mcp_notes_tool_add").arguments(ToolCallArguments::from(
            serde_json::json!({ "text": format!("a\n{}", "ż".repeat(300)) }),
        ));

        let actual = [true, false].map(|has_arguments| {
            let title = mcp_title(&fixture, has_arguments);
            (title.sub_title, title.header)
        });

        let name = "mcp_notes_tool_add";
        let arguments = format!("{{\"text\":\"a\\n{}…", "ż".repeat(188));
        let header = CallHeader::new(CallKind::Mcp, name);
        let expected = [
            (
                Some(format!("{name} {arguments}")),
                Some(header.clone().parameters(arguments)),
            ),
            (Some(name.to_string()), Some(header)),
        ];
        assert_eq!(actual, expected);
    }

    fn agent() -> Agent {
        // only allow read and search tools for this agent
        Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("read"), ToolName::new("fs_search")])
    }

    #[tokio::test]
    async fn test_restricted_tool_call() {
        let result = ToolRegistry::<()>::validate_tool_call(
            &agent(),
            &ToolName::new(ToolCatalog::Read(Default::default())),
        );
        assert!(result.is_ok(), "Tool call should be valid");
    }

    #[tokio::test]
    async fn test_restricted_tool_call_err() {
        let error = ToolRegistry::<()>::validate_tool_call(&agent(), &ToolName::new("write"))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "Tool 'write' is not available. Please try again with one of these tools: [read, fs_search]"
        );
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_wildcard() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("mcp_*"), ToolName::new("read")]);

        let actual = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("mcp_foo"));

        assert!(actual.is_ok());
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_multiple_tools() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("mcp_*"), ToolName::new("read")]);

        let actual_mcp_read =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("mcp_read"));
        let actual_mcp_write =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("mcp_write"));
        let actual_read = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read"));

        assert!(actual_mcp_read.is_ok());
        assert!(actual_mcp_write.is_ok());
        assert!(actual_read.is_ok());
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_no_match() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("mcp_*"), ToolName::new("read")]);

        let actual = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("write"));

        let expected = Error::NotAllowed {
            name: ToolName::new("write"),
            supported_tools: "mcp_*, read".to_string(),
        }
        .to_string();

        assert_eq!(actual.unwrap_err().to_string(), expected);
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_question_mark() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("read?"), ToolName::new("write")]);

        let actual_read1 =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read1"));
        let actual_readx =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("readx"));
        let actual_read = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read"));

        assert!(actual_read1.is_ok());
        assert!(actual_readx.is_ok());
        assert!(actual_read.is_err());
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_character_class() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("tool_[abc]"), ToolName::new("write")]);

        let actual_tool_a =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("tool_a"));
        let actual_tool_b =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("tool_b"));
        let actual_tool_c =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("tool_c"));
        let actual_tool_d =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("tool_d"));

        assert!(actual_tool_a.is_ok());
        assert!(actual_tool_b.is_ok());
        assert!(actual_tool_c.is_ok());
        assert!(actual_tool_d.is_err());
    }

    #[test]
    fn test_validate_tool_call_with_glob_pattern_double_wildcard() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("**"), ToolName::new("read")]);

        let actual_any_tool =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("any_tool_name"));
        let actual_nested =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("nested/tool"));

        assert!(actual_any_tool.is_ok());
        assert!(actual_nested.is_ok());
    }

    #[test]
    fn test_validate_tool_call_exact_match_with_special_chars() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("tool_[special]"), ToolName::new("read")]);

        let actual =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("tool_[special]"));

        // The glob pattern "tool_[special]" will match "tool_s", "tool_p",
        // etc., not the literal string So this test verifies that exact
        // matching doesn't work when the pattern is a valid glob
        assert!(actual.is_err());
    }

    #[test]
    fn test_validate_tool_call_backward_compatibility_exact_match() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![
            ToolName::new("read"),
            ToolName::new("write"),
            ToolName::new("fs_search"),
        ]);

        let actual_read = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read"));
        let actual_write =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("write"));
        let actual_invalid =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("delete"));

        assert!(actual_read.is_ok());
        assert!(actual_write.is_ok());
        assert!(actual_invalid.is_err());
    }

    #[test]
    fn test_validate_tool_call_empty_tools_list() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        );

        let actual = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read"));

        assert!(actual.is_err());
    }

    #[test]
    fn test_validate_tool_call_glob_with_prefix_suffix() {
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("mcp_*_tool")]);

        let actual_match =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("mcp_read_tool"));
        let actual_no_match =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("mcp_read"));

        assert!(actual_match.is_ok());
        assert!(actual_no_match.is_err());
    }

    #[test]
    fn test_validate_tool_call_capitalized_read_write() {
        // Test that capitalized "Read" and "Write" are accepted when agent has
        // lowercase versions
        let fixture = Agent::new(
            AgentId::new("test_agent"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .tools(vec![ToolName::new("read"), ToolName::new("write")]);

        let actual_read = ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("Read"));
        let actual_write =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("Write"));
        let actual_lowercase_read =
            ToolRegistry::<()>::validate_tool_call(&fixture, &ToolName::new("read"));

        assert!(actual_read.is_ok(), "Capitalized 'Read' should be accepted");
        assert!(
            actual_write.is_ok(),
            "Capitalized 'Write' should be accepted"
        );
        assert!(
            actual_lowercase_read.is_ok(),
            "Lowercase 'read' should still be accepted"
        );
    }

    #[test]
    fn test_ask_user_is_offered_only_when_it_is_turned_on() {
        let fixture = vec![
            ToolCatalog::AskUser(Default::default()).definition(),
            ToolCatalog::Followup(Default::default()).definition(),
        ];

        let actual = [false, true].map(|ask_user| {
            let mut tools = fixture.clone();
            retain_enabled_tools(&mut tools, &ForgeConfig { ask_user, ..Default::default() });
            tools
                .iter()
                .map(|tool| tool.name.to_string())
                .collect::<Vec<_>>()
        });

        let expected = [vec!["followup"], vec!["ask_user", "followup"]];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_worktree_is_offered_only_when_it_is_turned_on() {
        let fixture = [false, true];

        let actual = fixture.map(|agent_worktree| {
            let mut tools = vec![ToolCatalog::Worktree(Default::default()).definition()];
            let config = ForgeConfig { agent_worktree, ..Default::default() };
            retain_enabled_tools(&mut tools, &config);
            tools.len()
        });

        let expected = [0, 1];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_only_a_question_and_a_worktree_have_no_time_limit() {
        let default = Duration::from_secs(5);
        let fixture = [
            ToolCatalog::AskUser(Default::default()),
            ToolCatalog::Worktree(Default::default()),
            ToolCatalog::Shell(Default::default()),
        ];

        let actual = fixture.map(|tool| tool_call_limit(&tool, default));

        let expected = [None, None, Some(default)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_task_offers_a_fork_only_when_it_is_turned_on() {
        let env: Environment = Faker.fake();
        // Whether the description, the parameters and the types know the choice
        let offered = |fork_subagent: bool| {
            let config = ForgeConfig { fork_subagent, ..Default::default() };
            let tools = ToolRegistry::<()>::get_system_tools(
                &env,
                None,
                create_test_agents(),
                &build_template_config(&config),
            );
            let task = tools
                .iter()
                .find(|tool| tool.name.as_str() == "task")
                .expect("Task tool should exist");
            let schema = serde_json::to_string(&task.input_schema).unwrap();
            [
                task.description.contains("fork"),
                schema.contains("\"context\""),
                schema.contains("TaskContext") || schema.contains("fork"),
            ]
        };

        let actual = [offered(false), offered(true)];

        let expected = [[false; 3], [true; 3]];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_agents_see_only_the_agents_that_they_can_call() {
        let agent = |id: &str| agent_with_model(id, "test-model");
        let review = agent("review")
            .agents(vec![AgentId::SAGE])
            .tools(vec![ToolName::new("read"), ToolName::new("helper")]);
        let helper = Agent::private_id(&review.id, &AgentId::new("helper"));
        let helper = agent(helper.as_str()).parent(review.id.clone());
        let planner = agent("planner");
        let closed = agent("closed").agents(Vec::<AgentId>::new());
        let agents = vec![
            review.clone(),
            helper.clone(),
            planner.clone(),
            closed.clone(),
            agent("sage"),
        ];
        let fixture = ToolRegistry::new(Arc::new(TestServices::new(
            Parts::default()
                .config(ForgeConfig::default().tool_timeout_secs(5u64))
                .agents(agents),
        )));

        let mut actual = Vec::new();
        for caller in [&review, &helper, &planner, &closed] {
            let tools = fixture.list(caller, None).await.unwrap();
            let description = tools
                .iter()
                .find(|tool| tool.name.as_str() == "task")
                .map(|tool| tool.description.clone())
                .unwrap();
            let described = description
                .lines()
                .filter(|line| line.contains("**"))
                .map(str::to_string)
                .collect::<Vec<_>>();
            // `helper` is a name that only `review` itself can use
            assert!(!description.contains("Tools: read, helper"));
            let called = tools
                .iter()
                .map(|tool| tool.name.to_string())
                .filter(|name| {
                    ["review", "helper", "planner", "closed", "sage"].contains(&name.as_str())
                })
                .collect::<Vec<_>>();
            actual.push((described, called));
        }

        let list = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        };
        // `sage` is turned off in the description, unless the agent names it
        let shared = (
            list(&["- **closed**", "- **planner**", "- **review**"]),
            list(&["review", "planner", "closed", "sage"]),
        );
        let expected = vec![
            (
                list(&["- **helper**", "- **sage**"]),
                list(&["helper", "sage"]),
            ),
            shared.clone(),
            shared,
            (vec![], vec![]),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_task_tool_description_is_stable_across_agent_order() {
        use fake::{Fake, Faker};
        let env: Environment = Faker.fake();
        let template_config = TemplateConfig::default();
        let agents = create_test_agents();
        let mut reversed_agents = agents.clone();
        reversed_agents.reverse();

        let fixture = ToolRegistry::<()>::get_system_tools(&env, None, agents, &template_config);
        let actual =
            ToolRegistry::<()>::get_system_tools(&env, None, reversed_agents, &template_config);

        let expected = fixture
            .iter()
            .find(|tool| tool.name.as_str() == "task")
            .expect("Task tool should exist")
            .description
            .clone();
        let actual = actual
            .iter()
            .find(|tool| tool.name.as_str() == "task")
            .expect("Task tool should exist")
            .description
            .clone();

        assert_eq!(actual, expected);
    }
}

#[cfg(test)]
fn create_test_agents() -> Vec<forge_domain::Agent> {
    use forge_domain::{Agent, AgentId, ModelId, ProviderId, ToolName};

    vec![
        Agent::new(
            AgentId::new("sage"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .id(AgentId::new("sage"))
        .title("Research Agent")
        .description("Specialized in researching codebases")
        .tools(vec![
            ToolName::new("read"),
            ToolName::new("fs_search"),
            ToolName::new("fetch"),
        ]),
        Agent::new(
            AgentId::new("debug"),
            ProviderId::ANTHROPIC,
            ModelId::new("claude-3-5-sonnet-20241022"),
        )
        .id(AgentId::new("debug"))
        .title("Debug Agent")
        .description("Specialized in debugging issues")
        .tools(vec![
            ToolName::new("read"),
            ToolName::new("shell"),
            ToolName::new("fs_search"),
            ToolName::new("fetch"),
        ]),
    ]
}

#[cfg(test)]
fn create_test_model(
    id: &str,
    modalities: Vec<forge_domain::InputModality>,
) -> forge_domain::Model {
    use forge_domain::{Model, ModelId};

    Model {
        id: ModelId::new(id),
        name: Some(format!("Test {}", id)),
        description: None,
        context_length: Some(128000),
        tools_supported: Some(true),
        supports_parallel_tool_calls: Some(true),
        supports_reasoning: Some(false),
        supports_reasoning_off: false,
        input_modalities: modalities,
    }
}

#[test]
fn test_template_rendering_in_tool_descriptions() {
    use fake::{Fake, Faker};

    let env: Environment = Faker.fake();
    let template_config = TemplateConfig { max_line_length: 2000, ..Default::default() };

    let actual =
        ToolRegistry::<()>::get_system_tools(&env, None, create_test_agents(), &template_config);
    let fs_search_tool = actual
        .iter()
        .find(|t| t.name.as_str() == "fs_search")
        .unwrap();

    // The description should not contain unrendered template variables
    assert!(
        !fs_search_tool.description.contains("{{"),
        "Description should not contain unrendered template variable: {}",
        fs_search_tool.description
    );

    // The description should contain the expected usage info
    assert!(
        fs_search_tool.description.contains("ripgrep"),
        "Description should mention ripgrep: {}",
        fs_search_tool.description
    );
}

#[test]
fn test_dynamic_tool_description_with_vision_model() {
    use fake::{Fake, Faker};
    use forge_domain::InputModality;

    let env: Environment = Faker.fake();
    let template_config = TemplateConfig {
        max_read_size: 2000,
        max_line_length: 2000,
        max_image_size: 5000,
        ..Default::default()
    };
    let vision_model = create_test_model("gpt-4o", vec![InputModality::Text, InputModality::Image]);

    let tools_with_vision = ToolRegistry::<()>::get_system_tools(
        &env,
        Some(vision_model),
        create_test_agents(),
        &template_config,
    );
    let read_tool = tools_with_vision
        .iter()
        .find(|t| t.name.as_str() == "read")
        .unwrap();
    insta::assert_snapshot!(read_tool.description);
}

#[test]
fn test_dynamic_tool_description_with_text_only_model() {
    use fake::{Fake, Faker};
    use forge_domain::InputModality;

    let env: Environment = Faker.fake();
    let template_config = TemplateConfig {
        max_read_size: 2000,
        max_line_length: 2000,
        max_image_size: 5000,
        ..Default::default()
    };
    let text_only_model = create_test_model("gpt-3.5-turbo", vec![InputModality::Text]);

    let tools_text_only = ToolRegistry::<()>::get_system_tools(
        &env,
        Some(text_only_model),
        create_test_agents(),
        &template_config,
    );
    let read_tool = tools_text_only
        .iter()
        .find(|t| t.name.as_str() == "read")
        .unwrap();

    // Text-only model should NOT see image and PDF support
    insta::assert_snapshot!(read_tool.description);
}

#[test]
fn test_validate_tool_modality_with_image_file_and_vision_model() {
    use forge_domain::{InputModality, ToolCatalog};

    let vision_model = create_test_model("gpt-4o", vec![InputModality::Text, InputModality::Image]);
    let tool_input = ToolCatalog::Read(forge_domain::FSRead {
        file_path: "/home/user/test.png".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, Some(&vision_model));
    assert!(result.is_ok(), "Vision model should support image files");
}

#[test]
fn test_validate_tool_modality_with_image_file_and_text_only_model() {
    use forge_domain::{InputModality, ToolCatalog};

    let text_only_model = create_test_model("gpt-3.5-turbo", vec![InputModality::Text]);
    let tool_input = ToolCatalog::Read(forge_domain::FSRead {
        file_path: "/home/user/test.png".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, Some(&text_only_model));
    assert!(
        result.is_err(),
        "Text-only model should not support image files"
    );

    let error = result.unwrap_err();
    assert!(error.to_string().contains("requires image modality"));
    assert!(error.to_string().contains("read"));
}

#[test]
fn test_validate_tool_modality_with_text_file_and_text_only_model() {
    use forge_domain::{InputModality, ToolCatalog};

    let text_only_model = create_test_model("gpt-3.5-turbo", vec![InputModality::Text]);
    let tool_input = ToolCatalog::Read(forge_domain::FSRead {
        file_path: "/home/user/test.txt".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, Some(&text_only_model));
    assert!(result.is_ok(), "Text-only model should support text files");
}

#[test]
fn test_validate_tool_modality_with_no_model() {
    use forge_domain::ToolCatalog;

    let tool_input = ToolCatalog::Read(forge_domain::FSRead {
        file_path: "/home/user/test.png".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, None);
    assert!(
        result.is_ok(),
        "A missing model is not known to reject images"
    );
}

#[test]
fn test_validate_tool_modality_with_unknown_modalities() {
    use forge_domain::ToolCatalog;

    let unknown_model = create_test_model("local-model", vec![]);
    let tool_input = ToolCatalog::Read(forge_domain::FSRead {
        file_path: "/home/user/test.png".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, Some(&unknown_model));
    assert!(
        result.is_ok(),
        "An empty list means that the modalities are not known"
    );
}

#[test]
fn test_validate_tool_modality_with_non_read_tool() {
    use forge_domain::{InputModality, ToolCatalog};

    let text_only_model = create_test_model("gpt-3.5-turbo", vec![InputModality::Text]);
    let tool_input = ToolCatalog::Write(forge_domain::FSWrite {
        file_path: "/home/user/test.png".to_string(),
        content: "test".to_string(),
        ..Default::default()
    });

    let result = ToolRegistry::<()>::validate_tool_modality(&tool_input, Some(&text_only_model));
    assert!(
        result.is_ok(),
        "Non-read tools should pass modality validation"
    );
}

#[test]
fn test_has_image_extension() {
    // Test various image extensions (case-insensitive)
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.png"));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.PNG"));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.jpg"));
    assert!(ToolRegistry::<()>::has_image_extension(
        "/path/to/file.jpeg"
    ));
    assert!(ToolRegistry::<()>::has_image_extension(
        "/path/to/file.JPEG"
    ));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.gif"));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.bmp"));
    assert!(ToolRegistry::<()>::has_image_extension(
        "/path/to/file.webp"
    ));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.svg"));

    // Test relative paths
    assert!(ToolRegistry::<()>::has_image_extension("image.png"));
    assert!(ToolRegistry::<()>::has_image_extension(
        "../images/photo.jpg"
    ));
    assert!(ToolRegistry::<()>::has_image_extension("/path/to/file.pdf"));

    // Test non-image files
    assert!(!ToolRegistry::<()>::has_image_extension(
        "/path/to/file.txt"
    ));
    assert!(!ToolRegistry::<()>::has_image_extension("/path/to/file.rs"));
    assert!(!ToolRegistry::<()>::has_image_extension("/path/to/file"));
    assert!(!ToolRegistry::<()>::has_image_extension("README.md"));

    // Test edge cases
    assert!(!ToolRegistry::<()>::has_image_extension(""));
    assert!(ToolRegistry::<()>::has_image_extension(
        "file.with.dots.png"
    ));
    assert!(ToolRegistry::<()>::has_image_extension(".png")); // Hidden file with .png extension
}

#[test]
fn test_dynamic_tool_description_without_model() {
    use fake::{Fake, Faker};

    let env: Environment = Faker.fake();
    let template_config = TemplateConfig {
        max_read_size: 2000,
        max_image_size: 5000,
        max_line_length: 2000,
        ..Default::default()
    };

    let tools_no_model =
        ToolRegistry::<()>::get_system_tools(&env, None, create_test_agents(), &template_config);
    let read_tool = tools_no_model
        .iter()
        .find(|t| t.name.as_str() == "read")
        .unwrap();

    // Only a model that is known to accept only text hides images and PDFs
    insta::assert_snapshot!(read_tool.description);
}

#[test]
fn test_dynamic_tool_description_with_unknown_modalities() {
    use fake::{Fake, Faker};
    use forge_domain::InputModality;

    let env: Environment = Faker.fake();
    let fixture = |modalities| {
        ToolRegistry::<()>::get_system_tools(
            &env,
            Some(create_test_model("local-model", modalities)),
            create_test_agents(),
            &TemplateConfig::default(),
        )
    };

    let actual = fixture(vec![]);

    let expected = fixture(vec![InputModality::Text, InputModality::Image]);
    assert_eq!(actual, expected);
}

#[test]
fn test_all_rendered_tool_descriptions() {
    use fake::{Fake, Faker};

    let mut env: Environment = Faker.fake();
    env.cwd = "/home/user/project".into();

    let template_config = TemplateConfig {
        max_read_size: 2000,
        max_line_length: 2000,
        max_image_size: 5000,
        stdout_max_prefix_length: 200,
        stdout_max_suffix_length: 200,
        stdout_max_line_length: 2000,
        fork_subagent: false,
    };

    let tools =
        ToolRegistry::<()>::get_system_tools(&env, None, create_test_agents(), &template_config);

    // Verify all tools have rendered descriptions (no template syntax left)
    for tool in &tools {
        assert!(
            !tool.description.contains("{{"),
            "Tool '{}' has unrendered template variables:\n{}",
            tool.name,
            tool.description
        );
    }

    // Snapshot all rendered tool descriptions for visual verification
    // This will fail if a tool is renamed and descriptions reference the old
    // name
    let all_descriptions: Vec<_> = tools
        .iter()
        .map(|t| format!("### {}\n\n{}\n", t.name, t.description))
        .collect();

    insta::assert_snapshot!(
        "all_rendered_tool_descriptions",
        all_descriptions.join("\n---\n\n")
    );
}
