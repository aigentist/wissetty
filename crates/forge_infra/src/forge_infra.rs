use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use forge_app::{
    CommandInfra, DirectoryReaderInfra, EnvironmentInfra, FileDirectoryInfra, FileInfoInfra,
    FileReaderInfra, FileRemoverInfra, FileVisitorInfra, FileWriterInfra, GitInfra, HttpInfra,
    McpServerInfra, StrategyFactory, UserInfra, WalkerInfra,
};
use forge_domain::{
    AuthMethod, CommandOutput, FileInfo as FileInfoData, McpServerConfig, PermissionQuestion,
    PolicyPermission, ProviderId, URLParamSpec,
};
use forge_eventsource::EventSource;
use reqwest::header::HeaderMap;
use reqwest::{Response, Url};

use crate::auth::{AnyAuthStrategy, ForgeAuthStrategyFactory};
use crate::console::StdConsoleWriter;
use crate::env::{ForgeEnvironmentInfra, to_environment};
use crate::executor::ForgeCommandExecutorService;
use crate::fs_create_dirs::ForgeCreateDirsService;
use crate::fs_meta::ForgeFileMetaService;
use crate::fs_read::ForgeFileReadService;
use crate::fs_read_dir::ForgeDirectoryReaderService;
use crate::fs_remove::ForgeFileRemoveService;
use crate::fs_write::ForgeFileWriteService;
use crate::git::run_git;
use crate::http::ForgeHttpInfra;
use crate::inquire::ForgeInquire;
use crate::interaction::{Interaction, ask_client};
use crate::mcp_client::ForgeMcpClient;
use crate::mcp_server::ForgeMcpServer;
use crate::walker::ForgeWalkerService;

#[derive(Clone)]
pub struct ForgeInfra {
    // TODO: Drop the "Service" suffix. Use names like ForgeFileReader,
    // ForgeFileWriter, ForgeHttpClient etc.
    file_read_service: Arc<ForgeFileReadService>,
    file_write_service: Arc<ForgeFileWriteService>,
    file_remove_service: Arc<ForgeFileRemoveService>,
    config_infra: Arc<ForgeEnvironmentInfra>,
    file_meta_service: Arc<ForgeFileMetaService>,
    create_dirs_service: Arc<ForgeCreateDirsService>,
    directory_reader_service: Arc<ForgeDirectoryReaderService>,
    command_executor_service: Arc<ForgeCommandExecutorService>,
    inquire_service: Arc<ForgeInquire>,
    mcp_server: ForgeMcpServer,
    walker_service: Arc<ForgeWalkerService>,
    http_service: Arc<ForgeHttpInfra<ForgeFileWriteService>>,
    strategy_factory: Arc<ForgeAuthStrategyFactory>,
    output_printer: Arc<StdConsoleWriter>,
    interaction: Interaction,
}

impl ForgeInfra {
    /// Creates a new [`ForgeInfra`] with all infrastructure services
    /// initialized.
    ///
    /// # Arguments
    /// * `cwd` - The working directory for command execution and environment
    ///   resolution
    /// * `config` - Pre-read application configuration; used only at
    ///   construction time to initialize infrastructure services
    pub fn new(cwd: PathBuf, config: forge_config::ForgeConfig) -> Self {
        let env = to_environment(cwd.clone());
        let config_infra = Arc::new(ForgeEnvironmentInfra::new(cwd, config.clone()));
        let file_write_service = Arc::new(ForgeFileWriteService::new());
        let config = config_infra.cached_config().unwrap_or(config);

        let http_service = Arc::new(ForgeHttpInfra::new(
            config.clone(),
            file_write_service.clone(),
        ));
        let file_read_service = Arc::new(ForgeFileReadService::new());
        let file_meta_service = Arc::new(ForgeFileMetaService);
        let directory_reader_service = Arc::new(ForgeDirectoryReaderService::new(
            config_infra
                .cached_config()
                .map(|c| c.max_parallel_file_reads)
                .unwrap_or(4),
        ));
        let output_printer = Arc::new(StdConsoleWriter::default());

        Self {
            file_read_service,
            file_write_service,
            file_remove_service: Arc::new(ForgeFileRemoveService::new()),
            config_infra,
            file_meta_service,
            create_dirs_service: Arc::new(ForgeCreateDirsService),
            directory_reader_service,
            command_executor_service: Arc::new(ForgeCommandExecutorService::new(
                env.clone(),
                output_printer.clone(),
            )),
            inquire_service: Arc::new(ForgeInquire::new()),
            mcp_server: ForgeMcpServer,
            walker_service: Arc::new(ForgeWalkerService::new()),
            strategy_factory: Arc::new(ForgeAuthStrategyFactory::new(config.http)),
            http_service,
            output_printer,
            interaction: Interaction::default(),
        }
    }

    /// Sets who answers the questions of this session, by default the user in
    /// the terminal.
    pub fn interaction(mut self, interaction: Interaction) -> Self {
        self.interaction = interaction;
        self
    }
}

impl ForgeInfra {
    /// Returns the current application configuration, re-reading from disk if
    /// the cache was invalidated by a prior `update_environment` call.
    ///
    /// # Errors
    ///
    /// Returns an error if the disk read fails.
    pub fn config(&self) -> anyhow::Result<forge_config::ForgeConfig> {
        Ok(self.for_interaction(self.config_infra.cached_config()?))
    }

    /// A client draws the calls itself, so the layout for the terminal would
    /// only shorten and repeat what it shows.
    fn for_interaction(&self, mut config: forge_config::ForgeConfig) -> forge_config::ForgeConfig {
        config.tool_layout &= matches!(self.interaction, Interaction::Terminal);
        config
    }
}

impl EnvironmentInfra for ForgeInfra {
    type Config = forge_config::ForgeConfig;

    fn get_env_var(&self, key: &str) -> Option<String> {
        self.config_infra.get_env_var(key)
    }

    fn get_env_vars(&self) -> BTreeMap<String, String> {
        self.config_infra.get_env_vars()
    }

    fn get_environment(&self) -> forge_domain::Environment {
        self.config_infra.get_environment()
    }

    fn get_config(&self) -> anyhow::Result<forge_config::ForgeConfig> {
        Ok(self.for_interaction(self.config_infra.get_config()?))
    }

    async fn update_environment(
        &self,
        ops: Vec<forge_domain::ConfigOperation>,
    ) -> anyhow::Result<()> {
        self.config_infra.update_environment(ops).await
    }
}

#[async_trait::async_trait]
impl FileReaderInfra for ForgeInfra {
    async fn read_utf8(&self, path: &Path) -> anyhow::Result<String> {
        self.file_read_service.read_utf8(path).await
    }

    fn read_batch_utf8(
        &self,
        batch_size: usize,
        paths: Vec<PathBuf>,
    ) -> impl futures::Stream<Item = (PathBuf, anyhow::Result<String>)> + Send {
        self.file_read_service.read_batch_utf8(batch_size, paths)
    }

    async fn read(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        self.file_read_service.read(path).await
    }

    async fn range_read_utf8(
        &self,
        path: &Path,
        start_line: u64,
        end_line: u64,
    ) -> anyhow::Result<(String, FileInfoData)> {
        self.file_read_service
            .range_read_utf8(path, start_line, end_line)
            .await
    }

    async fn read_lines_utf8(
        &self,
        path: &Path,
        start_line: u64,
        end_line: u64,
        max_line_bytes: usize,
    ) -> anyhow::Result<forge_domain::ReadLinesOutput> {
        self.file_read_service
            .read_lines_utf8(path, start_line, end_line, max_line_bytes)
            .await
    }

    async fn read_prefix(&self, path: &Path, len: u64) -> anyhow::Result<Vec<u8>> {
        self.file_read_service.read_prefix(path, len).await
    }
}

#[async_trait::async_trait]
impl FileWriterInfra for ForgeInfra {
    async fn write(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
        self.file_write_service.write(path, contents).await
    }

    async fn append(&self, path: &Path, contents: Bytes) -> anyhow::Result<()> {
        self.file_write_service.append(path, contents).await
    }

    async fn write_temp(&self, prefix: &str, ext: &str, content: &str) -> anyhow::Result<PathBuf> {
        self.file_write_service
            .write_temp(prefix, ext, content)
            .await
    }
}

#[async_trait::async_trait]
impl FileInfoInfra for ForgeInfra {
    async fn is_binary(&self, path: &Path) -> anyhow::Result<bool> {
        self.file_meta_service.is_binary(path).await
    }

    async fn is_file(&self, path: &Path) -> anyhow::Result<bool> {
        self.file_meta_service.is_file(path).await
    }

    async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
        self.file_meta_service.exists(path).await
    }

    async fn file_size(&self, path: &Path) -> anyhow::Result<u64> {
        self.file_meta_service.file_size(path).await
    }
}
#[async_trait::async_trait]
impl FileRemoverInfra for ForgeInfra {
    async fn remove(&self, path: &Path) -> anyhow::Result<()> {
        self.file_remove_service.remove(path).await
    }
}

#[async_trait::async_trait]
impl FileDirectoryInfra for ForgeInfra {
    async fn create_dirs(&self, path: &Path) -> anyhow::Result<()> {
        self.create_dirs_service.create_dirs(path).await
    }
}

#[async_trait::async_trait]
impl CommandInfra for ForgeInfra {
    async fn execute_command(
        &self,
        command: String,
        working_dir: PathBuf,
        display: forge_domain::OutputDisplay,
        env_vars: Option<Vec<String>>,
        started: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> anyhow::Result<CommandOutput> {
        match self.interaction {
            Interaction::Terminal => {
                self.command_executor_service
                    .execute_command(command, working_dir, display, env_vars, started)
                    .await
            }
            Interaction::Client(_) => {
                // Such a command waits for no other one
                if let Some(started) = started {
                    let _ = started.send(());
                }
                // Nobody receives the live output, so the command never waits
                let (output, _) = tokio::sync::mpsc::channel(1);
                self.command_executor_service
                    .execute_command_detached(command, working_dir, env_vars, output)
                    .await
            }
        }
    }

    async fn execute_command_raw(
        &self,
        command: &str,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
    ) -> anyhow::Result<ExitStatus> {
        self.command_executor_service
            .execute_command_raw(command, working_dir, env_vars)
            .await
    }

    async fn execute_command_with_input(
        &self,
        command: String,
        working_dir: PathBuf,
        input: String,
        timeout: Duration,
    ) -> anyhow::Result<CommandOutput> {
        self.command_executor_service
            .execute_command_with_input(command, working_dir, input, timeout)
            .await
    }

    async fn execute_command_detached(
        &self,
        command: String,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
        output: tokio::sync::mpsc::Sender<String>,
    ) -> anyhow::Result<CommandOutput> {
        self.command_executor_service
            .execute_command_detached(command, working_dir, env_vars, output)
            .await
    }
}

#[async_trait::async_trait]
impl GitInfra for ForgeInfra {
    async fn run_git(&self, args: &[&str], dir: &Path) -> anyhow::Result<CommandOutput> {
        run_git(args, dir).await
    }
}

#[async_trait::async_trait]
impl UserInfra for ForgeInfra {
    fn can_prompt(&self) -> bool {
        match self.interaction {
            Interaction::Terminal => self.inquire_service.can_prompt(),
            Interaction::Client(_) => false,
        }
    }

    async fn prompt_question(&self, question: &str) -> anyhow::Result<Option<String>> {
        match self.interaction {
            Interaction::Terminal => self.inquire_service.prompt_question(question).await,
            Interaction::Client(_) => Ok(None),
        }
    }

    async fn select_one<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<T>> {
        match self.interaction {
            Interaction::Terminal => self.inquire_service.select_one(message, options).await,
            Interaction::Client(_) => Ok(None),
        }
    }

    async fn select_one_with_details<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        details: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<T>> {
        match self.interaction {
            Interaction::Terminal => {
                self.inquire_service
                    .select_one_with_details(message, details, options)
                    .await
            }
            Interaction::Client(_) => Ok(None),
        }
    }

    async fn confirm_permission(
        &self,
        question: PermissionQuestion,
    ) -> anyhow::Result<Option<PolicyPermission>> {
        match &self.interaction {
            Interaction::Terminal => self.inquire_service.confirm_permission(question).await,
            Interaction::Client(client) => Ok(ask_client(client, question).await),
        }
    }

    async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> anyhow::Result<Option<Vec<T>>> {
        match self.interaction {
            Interaction::Terminal => self.inquire_service.select_many(message, options).await,
            Interaction::Client(_) => Ok(None),
        }
    }
}

#[async_trait::async_trait]
impl McpServerInfra for ForgeInfra {
    type Client = ForgeMcpClient;

    async fn connect(
        &self,
        config: McpServerConfig,
        env_vars: &BTreeMap<String, String>,
        environment: &forge_domain::Environment,
    ) -> anyhow::Result<Self::Client> {
        self.mcp_server.connect(config, env_vars, environment).await
    }
}

#[async_trait::async_trait]
impl WalkerInfra for ForgeInfra {
    async fn walk(&self, config: forge_app::Walker) -> anyhow::Result<Vec<forge_app::WalkedFile>> {
        self.walker_service.walk(config).await
    }
}

#[async_trait::async_trait]
impl FileVisitorInfra for ForgeInfra {
    async fn visit_files<T, V, N>(&self, path: PathBuf, new_visitor: N) -> anyhow::Result<Vec<T>>
    where
        T: Send + 'static,
        V: FnMut(&Path, &mut dyn std::io::Read) -> Option<T> + Send + 'static,
        N: Fn() -> V + Send + 'static,
    {
        forge_walker::visit_files(path, new_visitor).await
    }
}

#[async_trait::async_trait]
impl HttpInfra for ForgeInfra {
    async fn http_get(&self, url: &Url, headers: Option<HeaderMap>) -> anyhow::Result<Response> {
        self.http_service.http_get(url, headers).await
    }

    async fn http_post(
        &self,
        url: &Url,
        headers: Option<HeaderMap>,
        body: Bytes,
    ) -> anyhow::Result<Response> {
        self.http_service.http_post(url, headers, body).await
    }

    async fn http_delete(&self, url: &Url) -> anyhow::Result<Response> {
        self.http_service.http_delete(url).await
    }

    async fn http_eventsource(
        &self,
        url: &Url,
        headers: Option<HeaderMap>,
        body: Bytes,
    ) -> anyhow::Result<EventSource> {
        self.http_service.http_eventsource(url, headers, body).await
    }
}
#[async_trait::async_trait]
impl DirectoryReaderInfra for ForgeInfra {
    async fn list_directory_entries(
        &self,
        directory: &Path,
    ) -> anyhow::Result<Vec<(PathBuf, bool)>> {
        self.directory_reader_service
            .list_directory_entries(directory)
            .await
    }

    async fn read_directory_files(
        &self,
        directory: &Path,
        pattern: Option<&str>,
    ) -> anyhow::Result<Vec<(PathBuf, String)>> {
        self.directory_reader_service
            .read_directory_files(directory, pattern)
            .await
    }
}

impl StrategyFactory for ForgeInfra {
    type Strategy = AnyAuthStrategy;
    fn create_auth_strategy(
        &self,
        provider_id: ProviderId,
        method: AuthMethod,
        required_params: Vec<URLParamSpec>,
    ) -> anyhow::Result<Self::Strategy> {
        self.strategy_factory
            .create_auth_strategy(provider_id, method, required_params)
    }
}

impl forge_domain::ConsoleWriter for ForgeInfra {
    fn write(&self, buf: &[u8]) -> std::io::Result<usize> {
        self.output_printer.write(buf)
    }

    fn write_err(&self, buf: &[u8]) -> std::io::Result<usize> {
        self.output_printer.write_err(buf)
    }

    fn flush(&self) -> std::io::Result<()> {
        self.output_printer.flush()
    }

    fn flush_err(&self) -> std::io::Result<()> {
        self.output_printer.flush_err()
    }
}

#[cfg(test)]
mod tests {
    use forge_domain::PermissionOperation;
    use pretty_assertions::assert_eq;
    use tokio::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::interaction::PermissionRequest;
    #[cfg(unix)]
    use crate::test_process::{is_in_terminal, run_in_terminal};

    fn client_fixture() -> (ForgeInfra, Receiver<PermissionRequest>) {
        let (client, requests) = channel(1);
        let config = forge_config::ForgeConfig::default();
        let infra =
            ForgeInfra::new(std::env::temp_dir(), config).interaction(Interaction::Client(client));
        (infra, requests)
    }

    fn question_fixture() -> PermissionQuestion {
        let operation =
            PermissionOperation::Execute { command: "make".to_string(), cwd: PathBuf::from("/w") };
        PermissionQuestion::new("Run command?", operation)
    }

    #[tokio::test]
    async fn test_client_answers_a_permission_question() {
        let (fixture, mut requests) = client_fixture();
        let client = async {
            let request = requests.recv().await.unwrap();
            request.answer.send(PolicyPermission::Accept).unwrap();
            request.question
        };

        let (answer, question) =
            tokio::join!(fixture.confirm_permission(question_fixture()), client);

        let actual = (answer.unwrap(), question);
        let expected = (Some(PolicyPermission::Accept), question_fixture());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_permission_question_without_an_answer() {
        let (fixture, mut requests) = client_fixture();
        let client = async { drop(requests.recv().await) };
        let (dropped, ()) = tokio::join!(fixture.confirm_permission(question_fixture()), client);
        drop(requests);
        let closed = fixture.confirm_permission(question_fixture()).await;

        let actual = [dropped.unwrap(), closed.unwrap()];

        let expected = [None, None];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_client_gets_no_other_question() {
        let (fixture, _requests) = client_fixture();
        let options = || vec!["a".to_string()];

        let actual = (
            fixture.can_prompt(),
            fixture.prompt_question("?").await.unwrap(),
            fixture.select_one("?", options()).await.unwrap(),
            fixture
                .select_one_with_details("?", "", options())
                .await
                .unwrap(),
            fixture.select_many("?", options()).await.unwrap(),
        );

        let expected = (false, None, None, None, None);
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_of_a_client_tells_its_start() {
        let (fixture, _requests) = client_fixture();
        let (started, has_started) = tokio::sync::oneshot::channel();
        let command = fixture.execute_command(
            "sleep 10".to_string(),
            std::env::temp_dir(),
            forge_domain::OutputDisplay::Plain,
            None,
            Some(started),
        );

        let actual = tokio::select! {
            start = has_started => start.is_ok(),
            _ = command => false,
        };

        assert!(actual);
    }

    /// In a terminal without input a command that inherits it waits forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_commands_of_a_client_have_no_input_and_complete_output() {
        if !is_in_terminal() {
            let actual = run_in_terminal(
                "forge_infra::tests::test_commands_of_a_client_have_no_input_and_complete_output",
            )
            .unwrap();
            let expected = "0";
            assert_eq!(actual, expected);
            return;
        }

        let (fixture, _requests) = client_fixture();
        let command = "cat; head -c 300000 /dev/zero | tr '\\0' x";

        let actual = tokio::time::timeout(
            Duration::from_secs(10),
            fixture.execute_command(
                command.to_string(),
                std::env::temp_dir(),
                forge_domain::OutputDisplay::Plain,
                None,
                None,
            ),
        )
        .await
        .unwrap()
        .unwrap();

        let expected = CommandOutput {
            command: command.to_string(),
            stdout: "x".repeat(300_000),
            stderr: String::new(),
            exit_code: Some(0),
        };
        assert_eq!(actual, expected);
    }
}
