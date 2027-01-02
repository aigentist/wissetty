use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow};
use forge_domain::{
    ActiveWorktree, Agent, CallKind, ChatResponse, ChatResponseContent, Metrics, NewWorktree,
    OutputDisplay, SubagentEvent, ThreadId, TimeLimit, TitleFormat, ToolCallContext, ToolCatalog,
    ToolOutput, WorktreeAction, WorktreeInput, WorktreeLosses, WorktreeRemoval, absolute_path,
    format_duration,
};
use tokio::sync::mpsc::{Receiver, channel};
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

use crate::call_display::{failure_title, has_layout, show};
use crate::fmt::content::FormatContent;
use crate::fmt::search_fmt::format_search;
use crate::operation::{TempContentFiles, ToolOperation, WorktreeOutput};
use crate::services::{Services, ShellService};
use crate::truncation::is_shell_output_truncated;
use crate::{
    AgentRegistry, ConversationService, EnvironmentInfra, FollowUpService, FsPatchService,
    FsReadService, FsRemoveService, FsSearchService, FsUndoService, FsWriteService,
    ImageReadService, NetFetchService, PlanCreateService, ProviderService, SkillFetchService,
    UserAnswer, WorktreeService,
};

/// Most pieces of command output that wait for the UI. A command that writes
/// faster has to wait.
const MAX_WAITING_PIECES: usize = 16;

/// The layout shows how long a command took if it was not shorter than this.
const MIN_SHOWN_TIME: Duration = Duration::from_secs(5);

/// Runs a command and measures how long it takes, without the time in which it
/// waits for other commands.
///
/// # Arguments
///
/// * `run` - Runs the command and tells its argument when the wait is over
/// * `started` - Is told the same and gets the time limit of the command
///
/// # Errors
///
/// Fails when the command fails
async fn measure<T, F: Future<Output = anyhow::Result<T>>>(
    run: impl FnOnce(Option<oneshot::Sender<TimeLimit>>) -> F,
    started: Option<oneshot::Sender<TimeLimit>>,
) -> anyhow::Result<(T, Duration)> {
    let called = Instant::now();
    let (sender, has_started) = oneshot::channel();
    let run = async {
        let result = run(Some(sender)).await;
        (result, Instant::now())
    };
    let start = async {
        // A command that never waits drops the sender
        let Ok(time_limit) = has_started.await else {
            return called;
        };
        if let Some(started) = started {
            let _ = started.send(time_limit);
        }
        Instant::now()
    };
    let ((result, end), start) = tokio::join!(run, start);
    Ok((result?, end - start))
}

/// Returns what the layout shows below the output of a command: that it failed
/// or how long it took, if there is anything to tell.
fn command_outcome(exit_code: Option<i32>, time: Duration) -> Option<TitleFormat> {
    let time = (time >= MIN_SHOWN_TIME).then(|| format!("took {}", format_duration(time)));
    let failure = match exit_code {
        Some(0) => {
            let title = TitleFormat::completion("Execute").sub_title(time?);
            return Some(title.kind(CallKind::Run));
        }
        Some(code) => format!("exit code {code}"),
        None => "ended by a signal".to_string(),
    };
    let reason: Vec<_> = [failure].into_iter().chain(time).collect();
    Some(failure_title(CallKind::Run, "Execute", &reason.join(" · ")))
}

/// Runs a command without a terminal and forwards its output while it runs.
/// Everything that arrived before its end is sent before this returns.
///
/// # Arguments
///
/// * `command` - The running command
/// * `pieces` - The output of the command
/// * `thread` - Thread of the subagent that runs the command, or nothing for
///   the main agent
/// * `context` - Context of the call
///
/// # Errors
///
/// Fails when the command fails, or when the UI no longer receives messages.
/// The command is dropped then.
async fn forward_output<T>(
    command: impl Future<Output = anyhow::Result<T>>,
    mut pieces: Receiver<String>,
    thread: Option<ThreadId>,
    context: &ToolCallContext,
) -> anyhow::Result<T> {
    let send = |piece| {
        context.send(match thread {
            Some(thread) => {
                let event = SubagentEvent::CommandOutput(piece);
                ChatResponse::Subagent { thread, event }
            }
            None => ChatResponse::CommandOutput(piece),
        })
    };
    let ended = Notify::new();
    let run = async {
        let result = command.await;
        ended.notify_one();
        Ok(result)
    };
    // Beside the command, which also has to go on while the UI is slow
    let forward = async {
        loop {
            tokio::select! {
                piece = pieces.recv() => match piece {
                    Some(piece) => send(piece).await?,
                    None => return anyhow::Ok(()),
                },
                // A background process can keep the sender and write forever
                () = ended.notified() => pieces.close(),
            }
        }
    };
    let (result, ()) = tokio::try_join!(run, forward)?;
    result
}

pub struct ToolExecutor<S> {
    services: Arc<S>,
}

impl<
    S: FsReadService
        + ImageReadService
        + FsWriteService
        + FsSearchService
        + NetFetchService
        + FsRemoveService
        + FsPatchService
        + FsUndoService
        + ShellService
        + FollowUpService
        + ConversationService
        + EnvironmentInfra<Config = forge_config::ForgeConfig>
        + PlanCreateService
        + SkillFetchService
        + AgentRegistry
        + ProviderService
        + Services,
> ToolExecutor<S>
{
    pub fn new(services: Arc<S>) -> Self {
        Self { services }
    }

    fn require_prior_read(
        &self,
        context: &ToolCallContext,
        raw_path: &str,
        action: &str,
    ) -> anyhow::Result<()> {
        let target_path = self.normalize_path(raw_path.to_string());
        let has_read = context.with_metrics(|metrics| {
            metrics.files_accessed.contains(&target_path)
                || metrics.files_accessed.contains(raw_path)
        })?;

        if has_read {
            Ok(())
        } else {
            Err(anyhow!(
                "You must read the file with the read tool before attempting to {action}.",
                action = action
            ))
        }
    }

    /// Creates the worktree of the conversation or removes it. The conversation
    /// is saved at once, so an interrupted turn does not lose the worktree.
    async fn change_worktree(
        &self,
        input: WorktreeInput,
        context: &ToolCallContext,
    ) -> anyhow::Result<WorktreeOutput> {
        if !context.allows_worktree() {
            anyhow::bail!(
                "Only the agent of the main conversation can create or remove a worktree"
            );
        }
        let active = context.active_worktree()?;
        match (input.action, active) {
            (WorktreeAction::Create, Some(active)) => anyhow::bail!(
                "You already work in the worktree {}. The user can leave it with /worktree leave.",
                active.path.display()
            ),
            (WorktreeAction::Create, None) => {
                let branch = input
                    .branch
                    .context("Creating a worktree needs the name of a new branch")?;
                let request = NewWorktree { branch, base: input.base };
                let cwd = self.services.get_environment().cwd;
                let created = self.services.create_worktree(request, &cwd).await?;
                if let Err(error) = self.save_worktree(&created.worktree, context).await {
                    self.services.discard_worktree(&created.worktree).await?;
                    return Err(error.context("The worktree was removed again"));
                }
                Ok(WorktreeOutput::Created(created))
            }
            (WorktreeAction::Remove, None) => {
                anyhow::bail!("This conversation has no active worktree")
            }
            (WorktreeAction::Remove, Some(active)) => {
                let confirmed = WorktreeLosses::default();
                match self.services.remove_worktree(&active, &confirmed).await? {
                    WorktreeRemoval::Refused(losses) => Ok(WorktreeOutput::Kept(active, losses)),
                    WorktreeRemoval::Removed => {
                        context.with_metrics(Metrics::forget_worktree)?;
                        let id = context.conversation_id();
                        self.services
                            .modify_conversation(&id, |conversation| {
                                conversation.metrics.forget_worktree()
                            })
                            .await?;
                        Ok(WorktreeOutput::Removed(active))
                    }
                }
            }
        }
    }

    /// Saves a new worktree in the conversation, then makes it the active one.
    async fn save_worktree(
        &self,
        worktree: &ActiveWorktree,
        context: &ToolCallContext,
    ) -> anyhow::Result<()> {
        self.services
            .modify_conversation(&context.conversation_id(), |conversation| {
                conversation.metrics.worktree = Some(worktree.clone())
            })
            .await?;
        context.with_metrics(|metrics| metrics.worktree = Some(worktree.clone()))
    }

    /// Refuses a call that would change the main directory while the agent
    /// works in a worktree, and any change while that worktree is missing.
    ///
    /// # Arguments
    /// * `tool_input` - The call, with absolute paths
    /// * `context` - The context with the active worktree
    ///
    /// # Errors
    /// Returns an error that tells the agent why the call was refused
    pub fn check_worktree(
        &self,
        tool_input: &ToolCatalog,
        context: &ToolCallContext,
    ) -> anyhow::Result<()> {
        let Some(worktree) = context.active_worktree()? else {
            return Ok(());
        };
        if let Some(path) = tool_input.changed_path() {
            return self.services.check_worktree(&worktree, Some(path));
        }
        match tool_input {
            ToolCatalog::Plan(_) => {
                let env = context.working_environment(self.services.get_environment())?;
                self.services
                    .check_worktree(&worktree, Some(&env.plans_path()))
            }
            ToolCatalog::Shell(_) => self.services.check_worktree(&worktree, None),
            _ => Ok(()),
        }
    }

    async fn dump_operation(&self, operation: &ToolOperation) -> anyhow::Result<TempContentFiles> {
        match operation {
            ToolOperation::NetFetch { input: _, output } => {
                let config = self.services.get_config()?;
                let original_length = output.content.len();
                let is_truncated = original_length > config.max_fetch_chars;
                let mut files = TempContentFiles::default();

                if is_truncated {
                    files = files.stdout(
                        self.create_temp_file("forge_fetch_", ".txt", &output.content)
                            .await?,
                    );
                }

                Ok(files)
            }
            ToolOperation::Shell { output } => {
                let config = self.services.get_config()?;
                let is_truncated = |content: &str| {
                    is_shell_output_truncated(
                        content,
                        config.max_stdout_prefix_lines,
                        config.max_stdout_suffix_lines,
                        config.max_stdout_line_chars,
                    )
                };

                let mut files = TempContentFiles::default();

                if is_truncated(&output.output.stdout) {
                    files = files.stdout(
                        self.create_temp_file("forge_shell_stdout_", ".txt", &output.output.stdout)
                            .await?,
                    );
                }
                if is_truncated(&output.output.stderr) {
                    files = files.stderr(
                        self.create_temp_file("forge_shell_stderr_", ".txt", &output.output.stderr)
                            .await?,
                    );
                }

                Ok(files)
            }
            _ => Ok(TempContentFiles::default()),
        }
    }

    /// Returns the absolute path without `.` and `..`, in the form in which
    /// [`ToolCatalog::to_policy_operation`] names it.
    fn normalize_path(&self, path: String) -> String {
        let env = self.services.get_environment();
        absolute_path(Path::new(&path), &env.cwd)
            .display()
            .to_string()
    }

    async fn create_temp_file(
        &self,
        prefix: &str,
        ext: &str,
        content: &str,
    ) -> anyhow::Result<std::path::PathBuf> {
        let path = tempfile::Builder::new()
            .disable_cleanup(true)
            .prefix(prefix)
            .suffix(ext)
            .tempfile()?
            .into_temp_path()
            .to_path_buf();
        self.services
            .write(
                path.to_string_lossy().to_string(),
                content.to_string(),
                true,
            )
            .await?;
        Ok(path)
    }

    async fn call_internal(
        &self,
        agent: &Agent,
        input: ToolCatalog,
        context: &ToolCallContext,
        started: Option<oneshot::Sender<TimeLimit>>,
    ) -> anyhow::Result<ToolOperation> {
        Ok(match input {
            ToolCatalog::Read(input) => {
                let normalized_path = self.normalize_path(input.file_path.clone());
                let output = self
                    .services
                    .read(
                        normalized_path,
                        input
                            .range
                            .as_ref()
                            .and_then(|r| r.start_line)
                            .map(|i| i as u64),
                        input
                            .range
                            .as_ref()
                            .and_then(|r| r.end_line)
                            .map(|i| i as u64),
                    )
                    .await?;

                (input, output).into()
            }
            ToolCatalog::Write(input) => {
                let normalized_path = self.normalize_path(input.file_path.clone());
                let output = self
                    .services
                    .write(normalized_path, input.content.clone(), input.overwrite)
                    .await?;
                (input, output).into()
            }
            ToolCatalog::FsSearch(input) => {
                let mut params = input.clone();
                params.path = Some(match params.path.filter(|path| !path.is_empty()) {
                    Some(path) => self.normalize_path(path),
                    None => self.services.get_environment().cwd.display().to_string(),
                });
                let output = self.services.search(params).await?;
                (input, output).into()
            }
            ToolCatalog::Remove(input) => {
                let normalized_path = self.normalize_path(input.path.clone());
                let output = self.services.remove(normalized_path).await?;
                (input, output).into()
            }
            ToolCatalog::Patch(input) => {
                let normalized_path = self.normalize_path(input.file_path.clone());
                let output = self
                    .services
                    .patch(
                        normalized_path,
                        input.old_string.clone(),
                        input.new_string.clone(),
                        input.replace_all,
                    )
                    .await?;
                (input, output).into()
            }
            ToolCatalog::MultiPatch(input) => {
                let normalized_path = self.normalize_path(input.file_path.clone());
                let output = self
                    .services
                    .multi_patch(normalized_path, input.edits.clone())
                    .await?;
                (input, output).into()
            }
            ToolCatalog::Undo(input) => {
                let normalized_path = self.normalize_path(input.path.clone());
                let output = self.services.undo(normalized_path).await?;
                (input, output).into()
            }
            ToolCatalog::Shell(input) => {
                let cwd = input
                    .cwd
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| self.services.get_environment().cwd.display().to_string());
                let normalized_cwd = self.normalize_path(cwd);
                let has_layout = has_layout(&*self.services);
                let display = if has_layout && !context.runs_commands_detached() {
                    let depth = context.thread().map_or(0, |thread| thread.depth);
                    OutputDisplay::Indented { depth }
                } else {
                    OutputDisplay::Plain
                };
                let run = |sender, started| {
                    self.services.execute(
                        input.command,
                        PathBuf::from(normalized_cwd),
                        input.keep_ansi,
                        display,
                        input.env,
                        input.description,
                        sender,
                        started,
                    )
                };
                let (output, time) = if context.runs_commands_detached() {
                    let (sender, pieces) = channel(MAX_WAITING_PIECES);
                    let run = measure(|started| run(Some(sender), started), started);
                    forward_output(run, pieces, context.detached_thread(), context).await?
                } else {
                    measure(|started| run(None, started), started).await?
                };
                if has_layout && let Some(title) = command_outcome(output.output.exit_code, time) {
                    show(context, [title.into()]).await;
                }
                output.into()
            }
            ToolCatalog::Fetch(input) => {
                let output = self.services.fetch(input.url.clone(), input.raw).await?;
                (input, output).into()
            }
            ToolCatalog::Followup(input) => {
                let output = self
                    .services
                    .follow_up(
                        input.question.clone(),
                        input
                            .option1
                            .clone()
                            .into_iter()
                            .chain(input.option2.clone())
                            .chain(input.option3.clone())
                            .chain(input.option4.clone())
                            .chain(input.option5.clone())
                            .collect(),
                        input.multiple,
                    )
                    .await?;
                output.into()
            }
            ToolCatalog::AskUser(input) => {
                let output = if context.allows_questions() {
                    self.services.ask_user(input).await?
                } else {
                    UserAnswer::Unavailable
                };
                ToolOperation::AskUser { output }
            }
            ToolCatalog::Worktree(input) => {
                let output = self.change_worktree(input, context).await?;
                ToolOperation::Worktree { output }
            }
            ToolCatalog::Plan(input) => {
                let output = self
                    .services
                    .create_plan(
                        input.plan_name.clone(),
                        input.version.clone(),
                        input.content.clone(),
                        context
                            .working_environment(self.services.get_environment())?
                            .plans_path(),
                    )
                    .await?;
                (input, output).into()
            }
            ToolCatalog::Skill(input) => {
                let skill = self.services.fetch_skill(agent, input.name.clone()).await?;
                ToolOperation::Skill { output: skill }
            }
            ToolCatalog::TodoWrite(input) => {
                let before = context.get_todos()?;
                context.update_todos(input.todos.clone())?;
                let after = context.get_todos()?;
                ToolOperation::TodoWrite { before, after }
            }
            ToolCatalog::TodoRead(_input) => {
                let todos = context.get_todos()?;
                ToolOperation::TodoRead { output: todos }
            }
            ToolCatalog::Task(_) => {
                // Task tools are handled in ToolRegistry before reaching here
                unreachable!("Task tool should be handled in ToolRegistry")
            }
        })
    }

    /// Runs a tool and sends its output to the UI.
    ///
    /// # Arguments
    ///
    /// * `tool_input` - The tool and its arguments
    /// * `context` - Context of the call
    /// * `started` - Is told when a command in the terminal starts, after it
    ///   waited for others
    ///
    /// # Errors
    ///
    /// Fails when the tool fails, or when the UI no longer receives messages.
    pub async fn execute(
        &self,
        agent: &Agent,
        tool_input: ToolCatalog,
        context: &ToolCallContext,
        started: Option<oneshot::Sender<TimeLimit>>,
    ) -> anyhow::Result<ToolOutput> {
        let tool_kind = tool_input.kind();
        let env = context.working_environment(self.services.get_environment())?;
        let config = self.services.get_config()?;

        // Enforce read-before-edit for patch operations
        let file_path = match &tool_input {
            ToolCatalog::Patch(input) => Some(&input.file_path),
            ToolCatalog::MultiPatch(input) => Some(&input.file_path),
            _ => None,
        };

        if let Some(path) = file_path {
            self.require_prior_read(context, path, "edit it")?;
        }

        // Enforce read-before-edit for overwrite writes
        if let ToolCatalog::Write(input) = &tool_input
            && input.overwrite
        {
            self.require_prior_read(context, &input.file_path, "overwrite it")?;
        }

        let execution_result = self
            .call_internal(agent, tool_input.clone(), context, started)
            .await;

        if let Err(ref error) = execution_result {
            tracing::error!(error = ?error, "Tool execution failed");
        }

        let operation = execution_result?;

        // Send formatted output message
        if let Some(output) = operation.to_content(&env) {
            context.send(output).await?;
        }
        show(
            context,
            operation.to_change(&self.services.get_environment().cwd),
        )
        .await;
        if config.tool_layout
            && let ToolOperation::FsSearch { input, output } = &operation
        {
            let text = format_search(input, output.as_ref(), &env.cwd);
            let content = ChatResponseContent::ToolOutput(text);
            show(context, [ChatResponse::TaskMessage { content }]).await;
        }

        let truncation_path = self.dump_operation(&operation).await?;

        context.with_metrics(|metrics| {
            operation.into_tool_output(tool_kind, truncation_path, &env, &config, metrics)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use forge_config::ForgeConfig;
    use forge_domain::{
        AgentThread, FSPatch, FSSearch, Metrics, ModelId, ProviderId, Shell, TodoItem, TodoStatus,
        TodoWrite,
    };
    use pretty_assertions::assert_eq;
    use tokio::sync::Notify;
    use tokio::sync::mpsc::Sender;
    use tokio::time::timeout;

    use super::*;
    use crate::test_services::{Parts, TestServices};

    const LIMIT: Duration = Duration::from_secs(5);

    fn agent() -> Agent {
        Agent::new("test", ProviderId::OPENAI, ModelId::new("model"))
    }

    fn context(ui: Sender<anyhow::Result<ChatResponse>>) -> ToolCallContext {
        ToolCallContext::new(Metrics::default()).sender(Some(ui))
    }

    fn piece(response: anyhow::Result<ChatResponse>) -> (ThreadId, String) {
        match response.unwrap() {
            ChatResponse::Subagent { thread, event: SubagentEvent::CommandOutput(piece) } => {
                (thread, piece)
            }
            other => panic!("Unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_search_runs_in_the_directory_of_the_session() {
        let fixture = TestServices::new(Parts::default());
        let executor = ToolExecutor::new(Arc::new(fixture.clone()));
        let context = ToolCallContext::new(Metrics::default());

        for path in [None, Some(""), Some("src"), Some("/other")] {
            let search = FSSearch { path: path.map(str::to_string), ..Default::default() };
            executor
                .call_internal(&agent(), ToolCatalog::FsSearch(search), &context, None)
                .await
                .unwrap();
        }

        let actual = fixture.searched();
        let expected = ["/project", "/project", "/project/src", "/other"].map(PathBuf::from);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_only_the_layout_shows_the_result_of_a_search() {
        let mut shown = Vec::new();
        let mut results = Vec::new();
        for tool_layout in [true, false] {
            let parts = Parts::default().config(ForgeConfig::default().tool_layout(tool_layout));
            let fixture = ToolExecutor::new(Arc::new(TestServices::new(parts)));
            let (ui, mut messages) = channel(1);
            let search = ToolCatalog::FsSearch(FSSearch::default());

            results.push(
                fixture
                    .execute(&agent(), search, &context(ui), None)
                    .await
                    .unwrap(),
            );
            shown.push(messages.recv().await.map(|message| match message.unwrap() {
                ChatResponse::TaskMessage { content } => content.as_str().to_string(),
                other => panic!("Unexpected event: {other:?}"),
            }));
        }

        assert_eq!(shown, [Some("no matches".to_string()), None]);
        assert_eq!(results.first(), results.last());
    }

    #[tokio::test]
    async fn test_only_a_successful_tool_reports_a_change() {
        let fixture = ToolExecutor::new(Arc::new(TestServices::new(Parts::default())));
        let (ui, mut messages) = channel(8);
        let context = context(ui);
        let patch = FSPatch { file_path: "a.rs".to_string(), ..Default::default() };
        let todos = vec![TodoItem { content: "Look".to_string(), status: TodoStatus::InProgress }];

        let unread = fixture
            .execute(&agent(), ToolCatalog::Patch(patch), &context, None)
            .await;
        let written = fixture
            .execute(
                &agent(),
                ToolCatalog::TodoWrite(TodoWrite { todos }),
                &context,
                None,
            )
            .await;
        drop(context);

        let mut actual = Vec::new();
        while let Some(message) = messages.recv().await {
            match message.unwrap() {
                ChatResponse::TodosChanged(todos) => {
                    actual.extend(todos.into_iter().map(|todo| (todo.content, todo.status)))
                }
                ChatResponse::TaskMessage { .. } => {}
                other => panic!("Unexpected event: {other:?}"),
            }
        }
        let expected = vec![("Look".to_string(), TodoStatus::InProgress)];
        assert_eq!(actual, expected);
        assert!(unread.is_err() && written.is_ok());
    }

    /// Runs a command that waits for others for 60 seconds. Returns what is
    /// shown below its output and the result for the model.
    async fn outcome(
        is_detached: bool,
        tool_layout: bool,
        exit_code: Option<i32>,
        seconds: u64,
    ) -> (Option<String>, ToolOutput) {
        let parts = Parts::default()
            .config(ForgeConfig::default().tool_layout(tool_layout))
            .exit_code(exit_code)
            .command_wait(Duration::from_secs(60))
            .command_time(Duration::from_secs(seconds));
        let fixture = ToolExecutor::new(Arc::new(TestServices::new(parts)));
        let (ui, mut messages) = channel(1);
        let thread = AgentThread::new(ThreadId::generate()).is_detached(is_detached);
        let context = context(ui).for_thread(Some(thread)).subagent_level(1);
        let command =
            ToolCatalog::Shell(Shell { command: "make".to_string(), ..Default::default() });

        let result = fixture
            .execute(&agent(), command, &context, None)
            .await
            .unwrap();

        let shown = messages
            .try_recv()
            .ok()
            .map(|message| match message.unwrap() {
                ChatResponse::TaskMessage { content: ChatResponseContent::ToolInput(title) } => {
                    let text = title.sub_title.unwrap_or_default();
                    format!("{:?} {text}", title.category)
                }
                other => panic!("Unexpected event: {other:?}"),
            });
        (shown, result)
    }

    #[tokio::test(start_paused = true)]
    async fn test_layout_shows_the_time_of_long_commands() {
        let fixture = [
            (Some(0), 4, None),
            (Some(0), 125, Some("Completion took 2m 5s")),
            (Some(3), 4, Some("Error exit code 3")),
            (Some(3), 42, Some("Error exit code 3 · took 42s")),
            (None, 42, Some("Error ended by a signal · took 42s")),
        ];

        for (exit_code, seconds, expected) in fixture {
            for is_detached in [false, true] {
                let (actual, result) = outcome(is_detached, true, exit_code, seconds).await;
                let (default, default_result) =
                    outcome(is_detached, false, exit_code, seconds).await;

                assert_eq!(actual.as_deref(), expected);
                assert_eq!(default, None);
                assert_eq!(result, default_result);
            }
        }
    }

    #[tokio::test]
    async fn test_output_is_sent_while_the_command_runs() {
        let thread = ThreadId::generate();
        let is_shown = Notify::new();
        let (ui, mut shown) = channel(1);
        let context = context(ui);
        let (sender, pieces) = channel(MAX_WAITING_PIECES);
        let fixture = async {
            sender.send("one".to_string()).await?;
            // Ends only after the UI has got the first piece
            is_shown.notified().await;
            sender.send("two".to_string()).await?;
            sender.send("three".to_string()).await?;
            Ok("done")
        };
        let ui = async {
            let first = piece(shown.recv().await.unwrap());
            is_shown.notify_one();
            let second = piece(shown.recv().await.unwrap());
            [first, second, piece(shown.recv().await.unwrap())]
        };

        let run = forward_output(fixture, pieces, Some(thread), &context);
        let (result, events) = timeout(LIMIT, async { tokio::join!(run, ui) })
            .await
            .unwrap();
        let actual = (result.unwrap(), events);

        let expected = (
            "done",
            ["one", "two", "three"].map(|text| (thread, text.to_string())),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_output_of_the_main_agent_has_no_thread() {
        let (ui, mut shown) = channel(1);
        let context = context(ui);
        let (sender, pieces) = channel(MAX_WAITING_PIECES);
        let fixture = async { Ok(sender.send("one".to_string()).await?) };

        let run = forward_output(fixture, pieces, None, &context);
        let (result, event) = timeout(LIMIT, async { tokio::join!(run, shown.recv()) })
            .await
            .unwrap();

        result.unwrap();
        let actual = event.unwrap().unwrap();
        assert!(
            matches!(&actual, ChatResponse::CommandOutput(piece) if piece == "one"),
            "{actual:?}"
        );
    }

    #[tokio::test]
    async fn test_command_ends_when_the_ui_is_closed() {
        let (ui, shown) = channel(1);
        drop(shown);
        let context = context(ui);
        let (sender, pieces) = channel(MAX_WAITING_PIECES);
        let fixture = async {
            sender.send("one".to_string()).await?;
            std::future::pending::<anyhow::Result<()>>().await
        };

        let run = forward_output(fixture, pieces, Some(ThreadId::generate()), &context);
        let actual = timeout(LIMIT, run).await.unwrap();

        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_command_goes_on_while_the_ui_reads_nothing() {
        let (ui, mut shown) = channel(1);
        let context = context(ui);
        let (sender, pieces) = channel(MAX_WAITING_PIECES);
        let has_ended = Notify::new();
        let fixture = async {
            for _ in 0..3 {
                sender.send("one".to_string()).await?;
                tokio::task::yield_now().await;
            }
            has_ended.notify_one();
            Ok("done")
        };
        let ui = async {
            has_ended.notified().await;
            [shown.recv().await, shown.recv().await, shown.recv().await]
        };

        let run = forward_output(fixture, pieces, Some(ThreadId::generate()), &context);
        let (result, events) = timeout(LIMIT, async { tokio::join!(run, ui) })
            .await
            .unwrap();
        let actual = (result.unwrap(), events.iter().flatten().count());

        let expected = ("done", 3);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_background_process_does_not_delay_the_end() {
        let (ui, _shown) = channel(MAX_WAITING_PIECES);
        let context = context(ui);
        let (sender, pieces) = channel(MAX_WAITING_PIECES);
        let _background = sender.clone();
        let fixture = async move {
            sender.send("one".to_string()).await?;
            Ok("done")
        };

        let run = forward_output(fixture, pieces, Some(ThreadId::generate()), &context);
        let actual = timeout(LIMIT, run).await.unwrap().unwrap();

        let expected = "done";
        assert_eq!(actual, expected);
    }
}
