use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use forge_app::domain::{
    CommandHook, CommandHookConfig, CommandHookFile, CommandHookInput, CommandHookOutcome,
    CommandHookStatus, escape_invisible,
};
use forge_app::{
    CommandHookService, CommandInfra, EnvironmentInfra, FileInfoInfra, FileReaderInfra,
    FileWriterInfra, UserInfra, compute_hash,
};
use forge_config::ForgeConfig;
use serde_json::json;
use strum_macros::Display;
use tokio::sync::OnceCell;

/// Answers for the hooks of one file: the hash of a hook and whether the user
/// accepted it.
type HookAnswers = BTreeMap<String, bool>;

/// Choices of the question about the hooks of a project.
#[derive(Clone, Display)]
enum TrustChoice {
    #[strum(to_string = "Accept all")]
    AcceptAll,
    #[strum(to_string = "Reject all")]
    RejectAll,
    #[strum(to_string = "Review one by one")]
    Review,
}

/// Choices for one hook in the review.
#[derive(Clone, Display)]
enum ReviewChoice {
    Accept,
    Reject,
    #[strum(to_string = "Skip to next")]
    Next,
    #[strum(to_string = "Back to previous")]
    Previous,
    #[strum(to_string = "Finish review")]
    Finish,
}

/// Runs the commands from the `hooks.json` of the user and of the project.
pub struct ForgeCommandHookService<I> {
    infra: Arc<I>,
    /// Read once, so that an agent cannot change its own hooks by editing a
    /// file during a session.
    hooks: OnceCell<Vec<CommandHook>>,
}

impl<I> ForgeCommandHookService<I> {
    /// Creates the service. The files are read when the first event happens.
    pub fn new(infra: Arc<I>) -> Self {
        Self { infra, hooks: OnceCell::new() }
    }
}

impl<I> ForgeCommandHookService<I>
where
    I: EnvironmentInfra<Config = ForgeConfig>
        + FileInfoInfra
        + FileReaderInfra
        + FileWriterInfra
        + UserInfra
        + CommandInfra,
{
    /// Reads the hooks of the user and then those of the project. A file that
    /// cannot be used gives a warning.
    async fn load(&self) -> CommandHookConfig {
        let mut config = CommandHookConfig::default();
        if self.is_disabled() {
            return config;
        }
        for (path, is_project) in self.paths() {
            match self.load_file(&path, is_project).await {
                Ok(file) => {
                    config.hooks.extend(file.hooks);
                    config.warnings.extend(file.warnings);
                }
                Err(err) => config
                    .warnings
                    .push(format!("Hooks in {} do not run: {err:#}", path.display())),
            }
        }
        config
    }

    fn is_disabled(&self) -> bool {
        self.infra
            .get_config()
            .is_ok_and(|config| config.disable_hooks)
    }

    /// Returns the files that can have hooks, in the order in which they run,
    /// and whether the file belongs to the project.
    fn paths(&self) -> Vec<(PathBuf, bool)> {
        let env = self.infra.get_environment();
        let user_path = env.hooks_user_path();
        let local_path = env.hooks_local_path();
        // Both are the same file when the project is the home directory
        if local_path == user_path {
            return vec![(user_path, false)];
        }
        vec![(user_path, false), (local_path, true)]
    }

    /// Reads a file without a check whether its hooks may run. Returns nothing
    /// if there is no file.
    async fn read_file(&self, path: &Path) -> anyhow::Result<Option<CommandHookConfig>> {
        if !self.infra.is_file(path).await.unwrap_or(false) {
            return Ok(None);
        }
        let content = self.infra.read_utf8(path).await?;
        let config = CommandHookConfig::parse(&content).context("The file is not valid")?;
        Ok(Some(config))
    }

    /// Reads the hooks of a file that may run. Asks about the hooks of a
    /// project that have no saved answer.
    async fn load_file(&self, path: &Path, is_project: bool) -> anyhow::Result<CommandHookConfig> {
        let Some(mut config) = self.read_file(path).await? else {
            return Ok(CommandHookConfig::default());
        };
        if !is_project {
            return Ok(config);
        }

        let mut answers = self.read_answers(path).await?;
        let mut seen = HashSet::new();
        let new_hooks: Vec<_> = config
            .hooks
            .iter()
            .map(|hook| (hook_hash(hook), hook))
            .filter(|(hash, _)| !answers.contains_key(hash) && seen.insert(hash.clone()))
            .collect();
        if !new_hooks.is_empty() {
            let given = self.ask(path, &new_hooks).await?;
            self.save_answers(path, &given).await?;
            answers.extend(given);
        }

        let is_open = |hook: &&CommandHook| !answers.contains_key(&hook_hash(hook));
        let warning = match config.hooks.iter().filter(is_open).count() {
            0 => None,
            1 => Some("1 hook does not run, because you have not accepted it".to_string()),
            count => Some(format!(
                "{count} hooks do not run, because you have not accepted them"
            )),
        };
        config
            .warnings
            .extend(warning.map(|warning| format!("{}: {warning}", path.display())));
        config
            .hooks
            .retain(|hook| answers.get(&hook_hash(hook)) == Some(&true));
        Ok(config)
    }

    /// Asks whether the hooks may run, for all at once or one by one. Hooks
    /// without an answer are missing in the result.
    async fn ask(
        &self,
        path: &Path,
        hooks: &[(String, &CommandHook)],
    ) -> anyhow::Result<HookAnswers> {
        let choice = self
            .infra
            .select_one_with_details(
                "Run the hooks of this project?",
                &summarize(hooks),
                vec![
                    TrustChoice::AcceptAll,
                    TrustChoice::RejectAll,
                    TrustChoice::Review,
                ],
            )
            .await?;
        let all = |answer: bool| hooks.iter().map(move |(hash, _)| (hash.clone(), answer));
        match choice {
            Some(TrustChoice::AcceptAll) => return Ok(all(true).collect()),
            Some(TrustChoice::RejectAll) => return Ok(all(false).collect()),
            Some(TrustChoice::Review) => {}
            None => return Ok(HookAnswers::new()),
        }

        self.review(path, hooks).await
    }

    /// Asks about one hook after the other. After the last one, the skipped
    /// hooks come back. The review ends when all have an answer or the user
    /// finishes it, and keeps the answers so far.
    async fn review(
        &self,
        path: &Path,
        hooks: &[(String, &CommandHook)],
    ) -> anyhow::Result<HookAnswers> {
        let count = hooks.len();
        let mut answers = HookAnswers::new();
        let mut index = 0;
        while let Some((hash, hook)) = hooks.get(index) {
            let mut choices = vec![ReviewChoice::Accept, ReviewChoice::Reject];
            if index + 1 < count {
                choices.push(ReviewChoice::Next);
            }
            if index > 0 {
                choices.push(ReviewChoice::Previous);
            }
            choices.push(ReviewChoice::Finish);
            let choice = self
                .infra
                .select_one_with_details(
                    &format!(
                        "Hook {} of {count}, {} undecided. Run it?",
                        index + 1,
                        count - answers.len()
                    ),
                    &describe(path, hook, answers.get(hash).copied()),
                    choices,
                )
                .await?;
            let accepted = match choice {
                Some(ReviewChoice::Accept) => true,
                Some(ReviewChoice::Reject) => false,
                Some(ReviewChoice::Next) => {
                    index += 1;
                    continue;
                }
                Some(ReviewChoice::Previous) => {
                    index -= 1;
                    continue;
                }
                Some(ReviewChoice::Finish) | None => break,
            };
            answers.insert(hash.clone(), accepted);
            let skipped = hooks
                .iter()
                .position(|(hash, _)| !answers.contains_key(hash));
            let Some(skipped) = skipped else { break };
            index = if index + 1 < count {
                index + 1
            } else {
                skipped
            };
        }
        Ok(answers)
    }

    /// Reads the answers for all files. There are none if the store is absent
    /// or has another format.
    async fn read_store(&self) -> anyhow::Result<BTreeMap<String, HookAnswers>> {
        let path = self.infra.get_environment().hooks_trust_path();
        if !self.infra.is_file(&path).await.unwrap_or(false) {
            return Ok(BTreeMap::new());
        }
        let content = self.infra.read_utf8(&path).await?;
        Ok(serde_json::from_str(&content).unwrap_or_default())
    }

    async fn read_answers(&self, path: &Path) -> anyhow::Result<HookAnswers> {
        let mut store = self.read_store().await?;
        Ok(store
            .remove(path.to_string_lossy().as_ref())
            .unwrap_or_default())
    }

    /// Adds answers to the store. It is read again, because another session can
    /// have changed it while the question was open.
    async fn save_answers(&self, path: &Path, answers: &HookAnswers) -> anyhow::Result<()> {
        if answers.is_empty() {
            return Ok(());
        }
        let mut store = self.read_store().await?;
        store
            .entry(path.to_string_lossy().into_owned())
            .or_default()
            .extend(answers.clone());
        let content = serde_json::to_string_pretty(&store)?;
        let store_path = self.infra.get_environment().hooks_trust_path();
        self.infra.write(&store_path, Bytes::from(content)).await
    }

    /// Returns the hooks of a file and whether they run, without a question.
    async fn list_file(&self, path: &Path, is_project: bool) -> anyhow::Result<CommandHookFile> {
        let config = match self.read_file(path).await {
            Ok(config) => config.unwrap_or_default(),
            Err(err) => CommandHookConfig { hooks: vec![], warnings: vec![format!("{err:#}")] },
        };
        let is_disabled = self.is_disabled();
        let answers = self.read_answers(path).await?;
        let status = |hook: &CommandHook| {
            if is_disabled {
                return CommandHookStatus::Disabled;
            }
            if !is_project {
                return CommandHookStatus::Active;
            }
            match answers.get(&hook_hash(hook)) {
                Some(true) => CommandHookStatus::Active,
                Some(false) => CommandHookStatus::Rejected,
                None => CommandHookStatus::Unanswered,
            }
        };
        let hooks = config.hooks.into_iter();
        Ok(CommandHookFile {
            path: path.to_path_buf(),
            hooks: hooks.map(|hook| (hook.clone(), status(&hook))).collect(),
            warnings: config.warnings,
        })
    }

    async fn run_hook(
        &self,
        hook: &CommandHook,
        input: &CommandHookInput,
        json: String,
    ) -> CommandHookOutcome {
        // Relative paths in the commands refer to the project of the session,
        // also while the agent works in a worktree
        let directory = self.infra.get_environment().cwd;
        let output = self
            .infra
            .execute_command_with_input(hook.command().to_string(), directory, json, hook.timeout())
            .await;
        match output {
            Ok(output) => hook.read_output(
                &input.event,
                output.exit_code,
                &output.stdout,
                &output.stderr,
            ),
            Err(err) => hook.failure(&format!("{err:#}")),
        }
    }
}

#[async_trait::async_trait]
impl<I> CommandHookService for ForgeCommandHookService<I>
where
    I: EnvironmentInfra<Config = ForgeConfig>
        + FileInfoInfra
        + FileReaderInfra
        + FileWriterInfra
        + UserInfra
        + CommandInfra,
{
    async fn run_command_hooks(&self, input: CommandHookInput) -> CommandHookOutcome {
        let mut outcome = CommandHookOutcome::default();
        let hooks = self
            .hooks
            .get_or_init(|| async {
                let config = self.load().await;
                // Shown once, with the first event
                outcome.warnings = config.warnings;
                config.hooks
            })
            .await;

        for hook in hooks.iter().filter(|hook| hook.matches(&input.event)) {
            let next = match serde_json::to_string(&input) {
                Ok(json) => self.run_hook(hook, &input, json).await,
                Err(err) => hook.failure(&err.to_string()),
            };
            outcome.extend(next);
            if outcome.block.is_some() {
                break;
            }
        }
        outcome.shorten()
    }

    async fn list_command_hooks(&self) -> anyhow::Result<Vec<CommandHookFile>> {
        let mut files = Vec::new();
        for (path, is_project) in self.paths() {
            files.push(self.list_file(&path, is_project).await?);
        }
        Ok(files)
    }
}

/// Returns a hash of everything that decides when and how a hook runs, so that
/// an answer ends with any change of the hook.
fn hook_hash(hook: &CommandHook) -> String {
    let content = json!([
        hook.kind().to_string(),
        hook.tools(),
        hook.command(),
        hook.timeout().as_secs(),
        hook.on_failure().to_string(),
    ]);
    compute_hash(content.to_string())
}

/// Returns the number of hooks and their events, for the trust question.
fn summarize(hooks: &[(String, &CommandHook)]) -> String {
    let mut events: Vec<_> = hooks
        .iter()
        .map(|(_, hook)| hook.kind().to_string())
        .collect();
    // The hooks of one event are next to each other
    events.dedup();
    let count = match hooks.len() {
        1 => "1 hook is".to_string(),
        count => format!("{count} hooks are"),
    };
    format!("{count} new or changed: {}", events.join(", "))
}

/// Returns everything about one hook and the answer so far, for its trust
/// question.
fn describe(path: &Path, hook: &CommandHook, answer: Option<bool>) -> String {
    let answer = match answer {
        Some(true) => "accepted",
        Some(false) => "rejected",
        None => "none yet",
    };
    let tools = hook.tools().map(|tools| format!(" ({tools})"));
    format!(
        "Your answer: {answer}. Hooks without an answer do not run.\n\
         Accept only if you trust this command and the scripts it runs. The scripts can change \
         later without a new question.\n{}\n\n{}{}, timeout {}s, on failure: {}\n  {}",
        escape_invisible(&path.display().to_string().replace('\n', "\\n")),
        hook.kind(),
        tools.unwrap_or_default(),
        hook.timeout().as_secs(),
        hook.on_failure(),
        // The indent shows which lines belong to the command
        hook.command_text().replace('\n', "\n  "),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::time::Duration;

    use fake::{Fake, Faker};
    use forge_app::domain::{
        AgentId, CommandHookEvent, CommandOutput, ConfigOperation, ConversationId, Environment,
        FileInfo, ToolName,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    /// Answer that takes the option focused first
    const FOCUSED: &str = "";

    /// In-memory files, the answers to the trust questions and the commands
    /// that were run. A command `exit N` ends with this code, `slow` takes too
    /// long and every other one succeeds.
    struct MockInfra {
        environment: Environment,
        config: ForgeConfig,
        files: Mutex<HashMap<PathBuf, String>>,
        /// Choices for the next questions. Without one, a question is closed.
        answers: Mutex<VecDeque<String>>,
        messages: Mutex<Vec<String>>,
        options: Mutex<Vec<String>>,
        prompts: Mutex<Vec<String>>,
        commands: Mutex<Vec<String>>,
    }

    impl MockInfra {
        fn new() -> Self {
            let environment: Environment = Faker.fake();
            Self {
                environment: environment
                    .cwd(PathBuf::from("/project"))
                    .base_path(PathBuf::from("/base")),
                config: ForgeConfig::default(),
                files: Default::default(),
                answers: Default::default(),
                messages: Default::default(),
                options: Default::default(),
                prompts: Default::default(),
                commands: Default::default(),
            }
        }

        fn answers(self, answers: &[&str]) -> Self {
            *self.answers.lock().unwrap() = answers.iter().map(ToString::to_string).collect();
            self
        }

        fn user_hooks(self, commands: &[&str]) -> Self {
            let path = self.environment.hooks_user_path();
            self.file(path, &hooks_fixture(commands))
        }

        fn project_hooks(self, commands: &[&str]) -> Self {
            let path = self.environment.hooks_local_path();
            self.file(path, &hooks_fixture(commands))
        }

        fn file(self, path: PathBuf, content: &str) -> Self {
            self.files.lock().unwrap().insert(path, content.to_string());
            self
        }
    }

    impl EnvironmentInfra for MockInfra {
        type Config = ForgeConfig;

        fn get_env_var(&self, _key: &str) -> Option<String> {
            None
        }

        fn get_env_vars(&self) -> BTreeMap<String, String> {
            BTreeMap::new()
        }

        fn get_environment(&self) -> Environment {
            self.environment.clone()
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            Ok(self.config.clone())
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for MockInfra {
        async fn is_binary(&self, _path: &Path) -> anyhow::Result<bool> {
            unimplemented!()
        }

        async fn is_file(&self, path: &Path) -> anyhow::Result<bool> {
            Ok(self.files.lock().unwrap().contains_key(path))
        }

        async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
            self.is_file(path).await
        }

        async fn file_size(&self, _path: &Path) -> anyhow::Result<u64> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileReaderInfra for MockInfra {
        async fn read_utf8(&self, path: &Path) -> anyhow::Result<String> {
            let files = self.files.lock().unwrap();
            files.get(path).cloned().context("File not found")
        }

        fn read_batch_utf8(
            &self,
            _batch_size: usize,
            _paths: Vec<PathBuf>,
        ) -> impl futures::Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
            futures::stream::empty()
        }

        async fn read(&self, _path: &Path) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }

        async fn range_read_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
        ) -> anyhow::Result<(String, FileInfo)> {
            unimplemented!()
        }

        async fn read_lines_utf8(
            &self,
            _path: &Path,
            _start_line: u64,
            _end_line: u64,
            _max_line_bytes: usize,
        ) -> anyhow::Result<forge_domain::ReadLinesOutput> {
            unimplemented!()
        }

        async fn read_prefix(&self, _path: &Path, _len: u64) -> anyhow::Result<Vec<u8>> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl FileWriterInfra for MockInfra {
        async fn write(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
            let contents = String::from_utf8(contents.to_vec())?;
            self.files
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), contents);
            Ok(())
        }

        async fn append(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn write_temp(
            &self,
            _prefix: &str,
            _ext: &str,
            _content: &str,
        ) -> anyhow::Result<PathBuf> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl UserInfra for MockInfra {
        fn can_prompt(&self) -> bool {
            unimplemented!()
        }

        async fn prompt_question(&self, _question: &str) -> anyhow::Result<Option<String>> {
            unimplemented!()
        }

        async fn select_one<T: Clone + std::fmt::Display + Send + 'static>(
            &self,
            _message: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            unimplemented!()
        }

        async fn select_one_with_details<T: Clone + std::fmt::Display + Send + 'static>(
            &self,
            message: &str,
            details: &str,
            options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            self.messages.lock().unwrap().push(message.to_string());
            self.prompts.lock().unwrap().push(details.to_string());
            let offered: Vec<_> = options.iter().map(ToString::to_string).collect();
            self.options.lock().unwrap().push(offered.join(", "));
            let answer = self.answers.lock().unwrap().pop_front();
            Ok(answer.map(|answer| {
                let mut options = options.into_iter();
                if answer == FOCUSED {
                    return options.next_back().unwrap();
                }
                options
                    .find(|option| option.to_string() == answer)
                    .expect("The question should offer the answer")
            }))
        }

        async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
            &self,
            _message: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<Vec<T>>> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl CommandInfra for MockInfra {
        async fn execute_command(
            &self,
            _command: String,
            _working_dir: PathBuf,
            _display: forge_domain::OutputDisplay,
            _env_vars: Option<Vec<String>>,
            _started: Option<tokio::sync::oneshot::Sender<forge_domain::TimeLimit>>,
        ) -> anyhow::Result<CommandOutput> {
            unimplemented!()
        }

        async fn execute_command_raw(
            &self,
            _command: &str,
            _working_dir: PathBuf,
            _env_vars: Option<Vec<String>>,
        ) -> anyhow::Result<std::process::ExitStatus> {
            unimplemented!()
        }

        async fn execute_command_with_input(
            &self,
            command: String,
            _working_dir: PathBuf,
            _input: String,
            _timeout: Duration,
        ) -> anyhow::Result<CommandOutput> {
            self.commands.lock().unwrap().push(command.clone());
            if command == "slow" {
                anyhow::bail!("timed out after 1 seconds");
            }
            let exit_code = command
                .strip_prefix("exit ")
                .map_or(0, |code| code.parse().unwrap());
            Ok(CommandOutput {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: Some(exit_code),
                command,
            })
        }

        async fn execute_command_detached(
            &self,
            _command: String,
            _working_dir: PathBuf,
            _env_vars: Option<Vec<String>>,
            _output: tokio::sync::mpsc::Sender<String>,
        ) -> anyhow::Result<CommandOutput> {
            unimplemented!()
        }
    }

    /// Content of a `hooks.json` that runs the commands before every tool
    fn hooks_fixture(commands: &[&str]) -> String {
        let hooks: Vec<_> = commands
            .iter()
            .map(|command| json!({ "type": "command", "command": command }))
            .collect();
        json!({ "hooks": { "PreToolUse": [{ "hooks": hooks }] } }).to_string()
    }

    fn input_fixture() -> CommandHookInput {
        CommandHookInput::new(
            ConversationId::generate(),
            PathBuf::from("/project"),
            AgentId::new("sage"),
            CommandHookEvent::PreToolUse {
                tool_name: ToolName::new("shell"),
                tool_input: json!({ "command": "ls" }),
                tool_use_id: None,
            },
        )
    }

    /// Runs the hooks of a new start of the application. Returns the outcome,
    /// the commands and the number of questions of this start.
    async fn run(infra: &Arc<MockInfra>) -> (CommandHookOutcome, Vec<String>, usize) {
        infra.commands.lock().unwrap().clear();
        infra.prompts.lock().unwrap().clear();
        let outcome = ForgeCommandHookService::new(infra.clone())
            .run_command_hooks(input_fixture())
            .await;
        let commands = infra.commands.lock().unwrap().clone();
        let prompts = infra.prompts.lock().unwrap().len();
        (outcome, commands, prompts)
    }

    fn commands(names: &[&str]) -> Vec<String> {
        names.iter().map(ToString::to_string).collect()
    }

    #[tokio::test]
    async fn test_user_hooks_run_before_project_hooks_until_a_block() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Accept all"])
                .user_hooks(&["user"])
                .project_hooks(&["exit 2", "never"]),
        );

        let actual = run(&fixture).await;

        let expected = (
            CommandHookOutcome::default().block("Blocked by the hook 'exit 2'"),
            commands(&["user", "exit 2"]),
            1,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_review_asks_about_each_hook_and_keeps_the_order() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Review one by one", "Accept", "Reject", "Accept"])
                .project_hooks(&["first\n\u{1b}[2J", "second", "third"]),
        );

        let (outcome, ran, _) = run(&fixture).await;

        let prompts = fixture.prompts.lock().unwrap().clone();
        let path = fixture.environment.hooks_local_path();
        let expected = [
            "3 hooks are new or changed: PreToolUse".to_string(),
            format!(
                "Your answer: none yet. Hooks without an answer do not run.\nAccept only if you trust this command and the scripts it runs. The scripts can \
                 change later without a new question.\n{}\n\nPreToolUse (*), timeout 600s, on \
                 failure: warn\n  first\n  \\u{{1b}}[2J",
                path.display()
            ),
        ];
        assert_eq!(prompts.len(), 4);
        assert_eq!(prompts.get(..2).unwrap(), expected);
        assert_eq!(ran, commands(&["first\n\u{1b}[2J", "third"]));
        assert_eq!(outcome, CommandHookOutcome::default());
    }

    /// Reviews three hooks and returns the questions and the commands that ran
    async fn review(answers: &[&str]) -> (Vec<String>, Vec<String>) {
        let answers = [&["Review one by one"], answers].concat();
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&answers)
                .project_hooks(&["first", "second", "third"]),
        );
        let (_, ran, _) = run(&fixture).await;
        let messages = fixture.messages.lock().unwrap().clone();
        (messages.into_iter().skip(1).collect(), ran)
    }

    #[tokio::test]
    async fn test_skipped_hook_comes_back_in_the_review() {
        let actual = review(&["Skip to next", "Accept", "Reject", "Accept"]).await;

        let expected = (
            commands(&[
                "Hook 1 of 3, 3 undecided. Run it?",
                "Hook 2 of 3, 3 undecided. Run it?",
                "Hook 3 of 3, 2 undecided. Run it?",
                "Hook 1 of 3, 1 undecided. Run it?",
            ]),
            commands(&["first", "second"]),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_review_goes_back_to_change_an_answer() {
        let actual = review(&["Accept", "Back to previous", "Reject", "Accept", "Accept"]).await;

        let expected = (
            commands(&[
                "Hook 1 of 3, 3 undecided. Run it?",
                "Hook 2 of 3, 2 undecided. Run it?",
                "Hook 1 of 3, 2 undecided. Run it?",
                "Hook 2 of 3, 2 undecided. Run it?",
                "Hook 3 of 3, 1 undecided. Run it?",
            ]),
            commands(&["second", "third"]),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_review_offers_only_steps_that_exist_until_it_is_finished() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&[
                    "Review one by one",
                    "Accept",
                    "Skip to next",
                    "Back to previous",
                    "Finish review",
                ])
                .project_hooks(&["first", "second", "third"]),
        );

        let (_, ran, _) = run(&fixture).await;

        let actual = fixture.options.lock().unwrap().clone();
        let expected = commands(&[
            "Accept all, Reject all, Review one by one",
            "Accept, Reject, Skip to next, Finish review",
            "Accept, Reject, Skip to next, Back to previous, Finish review",
            "Accept, Reject, Back to previous, Finish review",
            "Accept, Reject, Skip to next, Back to previous, Finish review",
        ]);
        assert_eq!(actual, expected);
        assert_eq!(ran, commands(&["first"]));
    }

    #[tokio::test]
    async fn test_first_selection_leaves_hooks_undecided() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&[FOCUSED; 2])
                .project_hooks(&["first", "second"]),
        );

        let (_, commands, prompts) = run(&fixture).await;

        let store_path = fixture.environment.hooks_trust_path();
        let is_saved = fixture.files.lock().unwrap().contains_key(&store_path);
        let actual = (commands, prompts, is_saved);
        let expected = (vec![], 2, false);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_closed_review_keeps_its_answers_and_asks_about_the_rest() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Review one by one", "Accept"])
                .project_hooks(&["first", "second"]),
        );

        let (outcome, ran, _) = run(&fixture).await;
        let next = run(&fixture).await;

        let path = fixture.environment.hooks_local_path();
        let warning = format!(
            "{}: 1 hook does not run, because you have not accepted it",
            path.display()
        );
        let expected = CommandHookOutcome::default().warnings(vec![warning]);
        assert_eq!((outcome, ran), (expected.clone(), commands(&["first"])));
        assert_eq!(next, (expected, commands(&["first"]), 1));
        assert_eq!(
            fixture.prompts.lock().unwrap().clone(),
            commands(&["1 hook is new or changed: PreToolUse"])
        );
    }

    /// Lists the hooks of a new start as commands with their status, and the
    /// warnings
    async fn list(infra: &Arc<MockInfra>) -> Vec<(Vec<(String, CommandHookStatus)>, Vec<String>)> {
        ForgeCommandHookService::new(infra.clone())
            .list_command_hooks()
            .await
            .unwrap()
            .into_iter()
            .map(|file| {
                let hooks = file.hooks.iter();
                let hooks = hooks.map(|(hook, status)| (hook.command_line(), *status));
                (hooks.collect(), file.warnings)
            })
            .collect()
    }

    #[tokio::test]
    async fn test_list_shows_the_saved_answer_of_each_hook() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Review one by one", "Accept", "Reject"])
                .project_hooks(&["a", "b", "c"]),
        );
        run(&fixture).await;

        let actual = list(&fixture).await;

        let expected = vec![
            (vec![], vec![]),
            (
                vec![
                    ("a".to_string(), CommandHookStatus::Active),
                    ("b".to_string(), CommandHookStatus::Rejected),
                    ("c".to_string(), CommandHookStatus::Unanswered),
                ],
                vec![],
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_list_does_not_ask_run_or_save() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Accept all"])
                .user_hooks(&["user"])
                .project_hooks(&["project"]),
        );
        let files = fixture.files.lock().unwrap().clone();

        let actual = list(&fixture).await;

        let expected = vec![
            (
                vec![("user".to_string(), CommandHookStatus::Active)],
                vec![],
            ),
            (
                vec![("project".to_string(), CommandHookStatus::Unanswered)],
                vec![],
            ),
        ];
        assert_eq!(actual, expected);
        assert_eq!(*fixture.files.lock().unwrap(), files);
        assert!(fixture.prompts.lock().unwrap().is_empty());
        assert!(fixture.commands.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_list_shows_disabled_hooks_and_wrong_files() {
        let mut fixture = MockInfra::new().user_hooks(&["user"]);
        fixture.config.disable_hooks = true;
        let path = fixture.environment.hooks_local_path();
        let fixture = Arc::new(fixture.file(path, "[]"));

        let actual = list(&fixture).await;

        let (hooks, warnings) = actual.last().unwrap();
        let expected = (
            vec![("user".to_string(), CommandHookStatus::Disabled)],
            vec![],
        );
        assert_eq!(actual.first().unwrap(), &expected);
        assert!(hooks.is_empty());
        assert!(
            warnings
                .first()
                .unwrap()
                .starts_with("The file is not valid")
        );
    }

    #[tokio::test]
    async fn test_saved_answer_is_used_without_a_question() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Accept all"])
                .project_hooks(&["project"]),
        );
        run(&fixture).await;

        let actual = run(&fixture).await;

        let expected = (CommandHookOutcome::default(), commands(&["project"]), 0);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_rejected_project_hooks_do_not_run() {
        let fixture = Arc::new(
            MockInfra::new()
                .answers(&["Reject all"])
                .user_hooks(&["user"])
                .project_hooks(&["project"]),
        );

        let actual = run(&fixture).await;

        let expected = (CommandHookOutcome::default(), commands(&["user"]), 1);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_unanswered_project_hooks_do_not_run_and_warn_once() {
        let fixture = Arc::new(MockInfra::new().project_hooks(&["project"]));
        let service = ForgeCommandHookService::new(fixture.clone());

        let actual = (
            service.run_command_hooks(input_fixture()).await,
            service.run_command_hooks(input_fixture()).await,
            fixture.commands.lock().unwrap().clone(),
        );

        let path = fixture.environment.hooks_local_path();
        let warning = format!(
            "{}: 1 hook does not run, because you have not accepted it",
            path.display()
        );
        let expected = (
            CommandHookOutcome::default().warnings(vec![warning]),
            CommandHookOutcome::default(),
            vec![],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_only_a_changed_hook_is_asked_again() {
        let fixture = MockInfra::new()
            .answers(&["Accept all"])
            .project_hooks(&["old", "same"]);
        let path = fixture.environment.hooks_local_path();
        let fixture = Arc::new(fixture);
        run(&fixture).await;
        let content = hooks_fixture(&["new", "same"]);
        fixture.files.lock().unwrap().insert(path, content);

        let (_, ran, _) = run(&fixture).await;

        let actual = fixture.prompts.lock().unwrap().clone();
        let expected = commands(&["1 hook is new or changed: PreToolUse"]);
        assert_eq!(actual, expected);
        assert_eq!(ran, commands(&["same"]));
    }

    #[test]
    fn test_hash_covers_every_setting_of_a_hook() {
        let fixture = [
            ("PreToolUse", "a", json!({ "command": "c" })),
            ("PostToolUse", "a", json!({ "command": "c" })),
            ("PreToolUse", "b", json!({ "command": "c" })),
            ("PreToolUse", "a", json!({ "command": "d" })),
            ("PreToolUse", "a", json!({ "command": "c", "timeout": 1 })),
            (
                "PreToolUse",
                "a",
                json!({ "command": "c", "onFailure": "block" }),
            ),
        ];

        let actual: HashSet<_> = fixture
            .iter()
            .map(|(event, matcher, hook)| {
                let mut hook = hook.clone();
                hook["type"] = json!("command");
                let file =
                    json!({ "hooks": { *event: [{ "matcher": matcher, "hooks": [hook] }] } });
                let config = CommandHookConfig::parse(&file.to_string()).unwrap();
                hook_hash(config.hooks.first().unwrap())
            })
            .collect();

        assert_eq!(actual.len(), fixture.len());
    }

    #[tokio::test]
    async fn test_edited_file_has_no_effect_during_a_session() {
        let fixture = Arc::new(MockInfra::new().user_hooks(&["first"]));
        let service = ForgeCommandHookService::new(fixture.clone());
        service.run_command_hooks(input_fixture()).await;
        fixture.files.lock().unwrap().clear();

        service.run_command_hooks(input_fixture()).await;

        let actual = fixture.commands.lock().unwrap().clone();
        let expected = commands(&["first", "first"]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_disabled_hooks_do_not_run_and_do_not_ask() {
        let mut fixture = MockInfra::new()
            .user_hooks(&["user"])
            .project_hooks(&["project"]);
        fixture.config.disable_hooks = true;

        let actual = run(&Arc::new(fixture)).await;

        let expected = (CommandHookOutcome::default(), vec![], 0);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_failed_hook_and_wrong_file_warn_and_the_rest_runs() {
        let fixture = MockInfra::new().user_hooks(&["slow", "user"]);
        let path = fixture.environment.hooks_local_path();
        let fixture = Arc::new(fixture.file(path.clone(), "[]"));

        let (actual, ran, _) = run(&fixture).await;

        assert_eq!(ran, commands(&["slow", "user"]));
        assert_eq!(actual.block, None);
        assert_eq!(actual.warnings.len(), 2);
        assert!(
            actual
                .warnings
                .first()
                .unwrap()
                .contains("The file is not valid")
        );
        assert_eq!(
            actual.warnings.last().unwrap(),
            "PreToolUse hook failed: timed out after 1 seconds (slow)"
        );
    }
}
