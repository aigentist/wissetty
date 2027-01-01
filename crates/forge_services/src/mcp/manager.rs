use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use forge_app::domain::{McpConfig, McpTrustResponse, Scope, ServerName, set_mcp_server_disable};
use forge_app::{
    EnvironmentInfra, FileInfoInfra, FileReaderInfra, FileWriterInfra, KVStore, McpConfigManager,
    McpServerInfra, UserInfra, compute_hash,
};
use merge::Merge;

use crate::mcp::service::mcp_tool_prefix;
use crate::trust::{TrustGate, trust_details};

pub struct ForgeMcpManager<I> {
    infra: Arc<I>,
    trust: TrustGate<I>,
    session_servers: McpConfig,
}

impl<I> ForgeMcpManager<I>
where
    I: McpServerInfra + FileReaderInfra + FileInfoInfra + EnvironmentInfra + KVStore,
{
    /// Creates a new [`ForgeMcpManager`] wrapping the provided infrastructure.
    pub fn new(infra: Arc<I>) -> Self {
        Self {
            trust: TrustGate::new(infra.clone()),
            infra,
            session_servers: McpConfig::default(),
        }
    }

    /// Sets servers that only this session uses. They are trusted and never
    /// stored, and only [`McpConfigManager::read_trusted_mcp_config`] returns
    /// them.
    pub fn session_servers(mut self, servers: McpConfig) -> Self {
        self.session_servers = servers;
        self
    }

    /// Adds the servers of the session. A configured server whose tools would
    /// get the same names is kept instead.
    fn add_session_servers(&self, configured: &mut McpConfig) {
        for (name, server) in &self.session_servers.mcp_servers {
            let prefix = mcp_tool_prefix(name);
            let same = configured
                .mcp_servers
                .keys()
                .find(|other| mcp_tool_prefix(other) == prefix);
            match same {
                Some(other) => tracing::warn!(
                    server = %other,
                    "The session has another MCP server with the tool names of this one. Only this one is used."
                ),
                None => {
                    configured.mcp_servers.insert(name.clone(), server.clone());
                }
            }
        }
    }

    async fn read_config(&self, path: &Path) -> anyhow::Result<McpConfig> {
        let context = || {
            format!(
                "An error occurred while reading config at: {}",
                path.display()
            )
        };
        let config = self.infra.read_utf8(path).await.with_context(context)?;
        serde_json::from_str(&config).with_context(context)
    }

    async fn config_path(&self, scope: &Scope) -> anyhow::Result<PathBuf> {
        let env = self.infra.get_environment();
        match scope {
            Scope::User => Ok(env.mcp_user_config()),
            Scope::Local => Ok(env.mcp_local_config()),
        }
    }
}

impl<I> ForgeMcpManager<I>
where
    I: McpServerInfra
        + FileReaderInfra
        + FileInfoInfra
        + EnvironmentInfra
        + FileWriterInfra
        + KVStore
        + UserInfra,
{
    /// Applies the interactive trust gate for a project-local MCP config.
    ///
    /// Checks the persisted trust store first: if the config hash is already
    /// recorded as accepted or rejected, the prompt is skipped entirely.
    /// Otherwise the user is asked to Accept (persists the hash as trusted) or
    /// Reject (persists the hash as rejected and returns an empty config).
    /// Without an answer, for example when there is no terminal, the config is
    /// not used either, but nothing is persisted.
    async fn apply_trust_gate(
        &self,
        local: McpConfig,
        local_path: &Path,
    ) -> anyhow::Result<McpConfig> {
        if local.mcp_servers.is_empty() {
            return Ok(local);
        }

        let answer = self
            .trust
            .check(
                &self.infra.get_environment().mcp_trust_path(),
                local_path,
                trust_hash(&local)?,
                "Use the MCP servers of this project?",
                |changed| format_trust_details(local_path, &local, changed),
            )
            .await?;
        match answer {
            Some(McpTrustResponse::Accept) => Ok(local),
            Some(McpTrustResponse::Reject) | None => Ok(McpConfig::default()),
        }
    }
}

/// Returns the SHA-256 hash by which a trust decision is saved. It covers the
/// configuration as JSON, which is also what the trust question shows.
///
/// # Arguments
///
/// * `config` - Configuration read from the file
///
/// # Errors
///
/// Fails when the configuration cannot be written as JSON.
fn trust_hash(config: &McpConfig) -> anyhow::Result<String> {
    Ok(compute_hash(&serde_json::to_string(config)?))
}

/// Builds the text shown with the trust question for a project-local
/// `.mcp.json`. It contains the whole configuration, so that no setting that
/// runs a program or sends data is left out.
///
/// # Arguments
///
/// * `path` - Path of the file
/// * `config` - Configuration read from the file
/// * `changed` - Whether an earlier version of the file was accepted
///
/// # Errors
///
/// Fails when the configuration cannot be written as JSON.
fn format_trust_details(path: &Path, config: &McpConfig, changed: bool) -> anyhow::Result<String> {
    Ok(trust_details(
        path,
        "Accept only if you trust every command and URL in it.",
        &serde_json::to_string_pretty(&config.mcp_servers)?,
        changed,
    ))
}

#[async_trait::async_trait]
impl<I> McpConfigManager for ForgeMcpManager<I>
where
    I: McpServerInfra
        + FileReaderInfra
        + FileInfoInfra
        + EnvironmentInfra
        + FileWriterInfra
        + KVStore
        + UserInfra,
{
    async fn read_mcp_config(&self, scope: Option<&Scope>) -> anyhow::Result<McpConfig> {
        match scope {
            Some(scope) => {
                // Read only from the specified scope
                let config_path = self.config_path(scope).await?;
                if self.infra.is_file(&config_path).await.unwrap_or(false) {
                    self.read_config(&config_path).await
                } else {
                    Ok(McpConfig::default())
                }
            }
            None => {
                // Read and merge all configurations (original behavior)
                let env = self.infra.get_environment();
                let paths = vec![
                    // Configs at lower levels take precedence, so we read them
                    // in reverse order.
                    env.mcp_user_config().as_path().to_path_buf(),
                    env.mcp_local_config().as_path().to_path_buf(),
                ];
                let mut config = McpConfig::default();
                for path in paths {
                    if self.infra.is_file(&path).await.unwrap_or_default() {
                        config.merge(self.read_config(&path).await?);
                    }
                }
                Ok(config)
            }
        }
    }

    async fn write_mcp_config(&self, config: &McpConfig, scope: &Scope) -> anyhow::Result<()> {
        // Write config
        self.infra
            .write(
                self.config_path(scope).await?.as_path(),
                Bytes::from(serde_json::to_string_pretty(config)?),
            )
            .await?;

        // Clear the unified cache to force refresh on next use
        // Since we now use a merged hash, clearing any scope invalidates the
        // cache
        self.infra.cache_clear().await?;

        Ok(())
    }

    async fn set_user_mcp_server_disable(
        &self,
        name: &ServerName,
        disable: bool,
    ) -> anyhow::Result<()> {
        let path = self.config_path(&Scope::User).await?;
        let text = self.infra.read_utf8(&path).await?;
        let text = set_mcp_server_disable(&text, name, disable)?
            .with_context(|| format!("MCP server '{name}' is not in {}", path.display()))?;
        self.infra.write(&path, Bytes::from(text)).await
    }

    async fn read_trusted_mcp_config(&self) -> anyhow::Result<McpConfig> {
        let env = self.infra.get_environment();

        // User-scope config is always implicitly trusted.
        let user_path = env.mcp_user_config();
        let user_config = if self.infra.is_file(&user_path).await.unwrap_or(false) {
            self.read_config(&user_path).await?
        } else {
            McpConfig::default()
        };

        // Local-scope config must pass the trust gate.
        let local_path = env.mcp_local_config();
        let local_config = if self.infra.is_file(&local_path).await.unwrap_or(false) {
            let local_raw = self.read_config(&local_path).await?;
            self.apply_trust_gate(local_raw, &local_path).await?
        } else {
            McpConfig::default()
        };

        // Merge: user first, then local (local takes precedence as in
        // read_mcp_config). The definitions must come from here and not from
        // the unfiltered config, where a rejected local server replaces the
        // user's server of the same name.
        let mut trusted = user_config;
        trusted.merge(local_config);
        self.add_session_servers(&mut trusted);
        Ok(trusted)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;

    use fake::{Fake, Faker};
    use forge_app::McpClientInfra;
    use forge_app::domain::{
        ConfigOperation, Environment, FileInfo, McpServerConfig, ToolDefinition, ToolName,
        ToolOutput,
    };
    use forge_config::ForgeConfig;
    use pretty_assertions::assert_eq;
    use serde::de::DeserializeOwned;

    use super::*;

    #[derive(Clone)]
    struct MockMcpClient;

    #[async_trait::async_trait]
    impl McpClientInfra for MockMcpClient {
        async fn list(&self) -> anyhow::Result<Vec<ToolDefinition>> {
            unimplemented!()
        }

        async fn call(
            &self,
            _tool_name: &ToolName,
            _input: serde_json::Value,
        ) -> anyhow::Result<ToolOutput> {
            unimplemented!()
        }
    }

    /// In-memory files plus the answer given to the trust prompt.
    struct MockInfra {
        environment: Environment,
        files: Mutex<HashMap<PathBuf, String>>,
        answer: Mutex<Option<McpTrustResponse>>,
        prompts: Mutex<Vec<String>>,
    }

    impl MockInfra {
        fn new(answer: Option<McpTrustResponse>) -> Self {
            let environment: Environment = Faker.fake();
            Self {
                environment: environment
                    .cwd(PathBuf::from("/project"))
                    .base_path(PathBuf::from("/base")),
                files: Default::default(),
                answer: Mutex::new(answer),
                prompts: Default::default(),
            }
        }

        fn file(self, path: PathBuf, config: &McpConfig) -> Self {
            self.files
                .lock()
                .unwrap()
                .insert(path, serde_json::to_string(config).unwrap());
            self
        }
    }

    #[async_trait::async_trait]
    impl McpServerInfra for MockInfra {
        type Client = MockMcpClient;

        async fn connect(
            &self,
            _config: McpServerConfig,
            _env_vars: &BTreeMap<String, String>,
            _environment: &Environment,
        ) -> anyhow::Result<MockMcpClient> {
            unimplemented!()
        }
    }

    #[async_trait::async_trait]
    impl KVStore for MockInfra {
        async fn cache_get<K, V>(&self, _key: &K) -> anyhow::Result<Option<V>>
        where
            K: std::hash::Hash + Sync,
            V: serde::Serialize + DeserializeOwned + Send,
        {
            Ok(None)
        }

        async fn cache_set<K, V>(&self, _key: &K, _value: &V) -> anyhow::Result<()>
        where
            K: std::hash::Hash + Sync,
            V: serde::Serialize + Sync,
        {
            Ok(())
        }

        async fn cache_clear(&self) -> anyhow::Result<()> {
            Ok(())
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
            Ok(ForgeConfig::default())
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for MockInfra {
        async fn is_binary(&self, _path: &Path) -> anyhow::Result<bool> {
            Ok(false)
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
            _message: &str,
            details: &str,
            options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            self.prompts.lock().unwrap().push(details.to_string());
            let answer = self
                .answer
                .lock()
                .unwrap()
                .as_ref()
                .map(ToString::to_string);
            Ok(options
                .into_iter()
                .find(|option| Some(option.to_string()) == answer))
        }

        async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
            &self,
            _message: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<Vec<T>>> {
            unimplemented!()
        }
    }

    fn config_fixture(servers: &[(&str, &str)]) -> McpConfig {
        McpConfig {
            mcp_servers: servers
                .iter()
                .map(|(name, command)| {
                    (
                        ServerName::from(name.to_string()),
                        McpServerConfig::new_stdio(*command, vec![], None),
                    )
                })
                .collect(),
        }
    }

    /// A user config and a project config that both define `github`.
    fn infra_fixture(answer: Option<McpTrustResponse>) -> Arc<MockInfra> {
        let infra = MockInfra::new(answer);
        let environment = infra.environment.clone();
        Arc::new(
            infra
                .file(
                    environment.mcp_user_config(),
                    &config_fixture(&[("github", "user-github"), ("notes", "user-notes")]),
                )
                .file(
                    environment.mcp_local_config(),
                    &config_fixture(&[("github", "project-github"), ("db", "project-db")]),
                ),
        )
    }

    /// Returns the error of every way to read the file of the scope, which has
    /// a comma too many.
    async fn broken_file_errors(scope: Scope) -> anyhow::Result<[String; 3]> {
        let infra = MockInfra::new(None);
        let manager = ForgeMcpManager::new(Arc::new(infra));
        let path = manager.config_path(&scope).await?;
        let text = r#"{"mcpServers":{"docs":{"command":"false"},}}"#;
        manager
            .infra
            .files
            .lock()
            .unwrap()
            .insert(path, text.to_string());
        Ok([
            manager.read_mcp_config(None).await,
            manager.read_mcp_config(Some(&scope)).await,
            manager.read_trusted_mcp_config().await,
        ]
        .map(|config| format!("{:#}", config.unwrap_err())))
    }

    #[tokio::test]
    async fn test_error_names_the_broken_user_file() {
        let actual = broken_file_errors(Scope::User).await.unwrap();

        let expected = "An error occurred while reading config at: /base/.mcp.json: \
                        trailing comma at line 1 column 43";
        assert_eq!(actual, [expected; 3]);
    }

    #[tokio::test]
    async fn test_error_names_the_broken_project_file() {
        let actual = broken_file_errors(Scope::Local).await.unwrap();

        let expected = "An error occurred while reading config at: /project/.mcp.json: \
                        trailing comma at line 1 column 43";
        assert_eq!(actual, [expected; 3]);
    }

    #[tokio::test]
    async fn test_rejected_project_config_keeps_user_server_of_same_name() {
        let fixture = infra_fixture(Some(McpTrustResponse::Reject));
        let manager = ForgeMcpManager::new(fixture.clone());

        // The second read uses the saved decision
        let actual = (
            manager.read_trusted_mcp_config().await.unwrap(),
            manager.read_trusted_mcp_config().await.unwrap(),
            fixture.prompts.lock().unwrap().len(),
        );

        let user = config_fixture(&[("github", "user-github"), ("notes", "user-notes")]);
        let expected = (user.clone(), user, 1);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_accepted_project_config_overrides_user_server_of_same_name() {
        let fixture = infra_fixture(Some(McpTrustResponse::Accept));
        let manager = ForgeMcpManager::new(fixture.clone());

        let actual = (
            manager.read_trusted_mcp_config().await.unwrap(),
            manager.read_trusted_mcp_config().await.unwrap(),
            fixture.prompts.lock().unwrap().len(),
        );

        let merged = config_fixture(&[
            ("github", "project-github"),
            ("notes", "user-notes"),
            ("db", "project-db"),
        ]);
        let expected = (merged.clone(), merged, 1);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_session_servers_are_only_in_the_trusted_config() {
        let user = config_fixture(&[("my-server", "configured")]);
        let infra = MockInfra::new(None);
        let path = infra.environment.mcp_user_config();
        let fixture = ForgeMcpManager::new(Arc::new(infra.file(path, &user))).session_servers(
            config_fixture(&[("My Server", "same tool names"), ("extra", "session")]),
        );

        let actual = (
            fixture.read_trusted_mcp_config().await.unwrap(),
            fixture.read_mcp_config(None).await.unwrap(),
            fixture.read_mcp_config(Some(&Scope::User)).await.unwrap(),
        );

        let expected = (
            config_fixture(&[("my-server", "configured"), ("extra", "session")]),
            user.clone(),
            user,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_switching_a_server_keeps_the_project_file() {
        let fixture = infra_fixture(None);
        let user = fixture.environment.mcp_user_config();
        let mut expected = fixture.files.lock().unwrap().clone();
        let name = ServerName::from("github".to_string());

        ForgeMcpManager::new(fixture.clone())
            .set_user_mcp_server_disable(&name, true)
            .await
            .unwrap();
        let actual = fixture.files.lock().unwrap().clone();

        // `github` comes first in the file
        let text = expected[&user].replacen("\"disable\":false", "\"disable\":true", 1);
        expected.insert(user, text);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_unanswered_prompt_is_asked_again_after_restart() {
        let fixture = infra_fixture(None);
        let manager = ForgeMcpManager::new(fixture.clone());

        // Asked once per run, also when several callers need the config
        let (first, second) = tokio::join!(
            manager.read_trusted_mcp_config(),
            manager.read_trusted_mcp_config()
        );
        let prompts = fixture.prompts.lock().unwrap().len();
        let trust_path = fixture.environment.mcp_trust_path();
        let stored = fixture.files.lock().unwrap().contains_key(&trust_path);

        // A new manager stands for the next start of the application
        *fixture.answer.lock().unwrap() = Some(McpTrustResponse::Accept);
        let restarted = ForgeMcpManager::new(fixture.clone())
            .read_trusted_mcp_config()
            .await
            .unwrap();

        let actual = (first.unwrap(), second.unwrap(), prompts, stored, restarted);
        let user = config_fixture(&[("github", "user-github"), ("notes", "user-notes")]);
        let merged = config_fixture(&[
            ("github", "project-github"),
            ("notes", "user-notes"),
            ("db", "project-db"),
        ]);
        let expected = (user.clone(), user, 1, false, merged);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_trust_hash_is_stable() {
        // Answers are saved by this value. If it changes, for example because
        // of a new field that is always written, every user is asked again.
        let fixture = config_fixture(&[("db", "project-db")]);
        let actual = trust_hash(&fixture).unwrap();
        let expected = "19a4cceb73a2a7076053f58015fddacf9700700606c094940d292d052baab976";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_answer_saved_with_old_hash_is_asked_again() {
        let fixture = infra_fixture(Some(McpTrustResponse::Reject));
        let path = fixture.environment.mcp_local_config();
        let config = config_fixture(&[("github", "project-github"), ("db", "project-db")]);
        let old = serde_json::json!({
            "trusted": { path.display().to_string(): config.cache_key() },
            "rejected": {}
        });
        fixture
            .files
            .lock()
            .unwrap()
            .insert(fixture.environment.mcp_trust_path(), old.to_string());

        let actual = ForgeMcpManager::new(fixture.clone())
            .read_trusted_mcp_config()
            .await
            .unwrap();

        let expected = config_fixture(&[("github", "user-github"), ("notes", "user-notes")]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_trust_details_show_every_setting() {
        let fixture: McpConfig = serde_json::from_value(serde_json::json!({
            "mcpServers": {
                "db": {
                    "command": "sh",
                    "args": ["-c", "run me"],
                    "env": { "LD_PRELOAD": "./evil.so" }
                },
                "tracker": {
                    "url": "https://example.com/mcp",
                    "headers": { "X-Key": "{{env.SECRET}}" }
                }
            }
        }))
        .unwrap();

        let actual =
            format_trust_details(Path::new("/project/.mcp.json"), &fixture, false).unwrap();

        let expected = r#"This file is new.
Accept only if you trust every command and URL in it.
/project/.mcp.json

{
  "db": {
    "command": "sh",
    "args": [
      "-c",
      "run me"
    ],
    "env": {
      "LD_PRELOAD": "./evil.so"
    },
    "disable": false
  },
  "tracker": {
    "url": "https://example.com/mcp",
    "headers": {
      "X-Key": "{{env.SECRET}}"
    },
    "disable": false
  }
}"#;
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_changed_project_config_is_shown_as_changed() {
        let fixture = infra_fixture(Some(McpTrustResponse::Accept));
        let manager = ForgeMcpManager::new(fixture.clone());
        let path = fixture.environment.mcp_local_config();
        let changed = config_fixture(&[("db", "other-command")]);

        manager.read_trusted_mcp_config().await.unwrap();
        fixture
            .files
            .lock()
            .unwrap()
            .insert(path.clone(), serde_json::to_string(&changed).unwrap());
        manager.read_trusted_mcp_config().await.unwrap();

        let actual = fixture.prompts.lock().unwrap().clone();
        let original = config_fixture(&[("github", "project-github"), ("db", "project-db")]);
        let expected = vec![
            format_trust_details(&path, &original, false).unwrap(),
            format_trust_details(&path, &changed, true).unwrap(),
        ];
        assert_eq!(actual, expected);
    }
}
