use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use forge_app::domain::{
    McpConfig, McpServerConfig, McpServers, ServerName, ToolCallFull, ToolDefinition, ToolName,
    ToolOutput, ToolValue,
};
use forge_app::{
    EnvironmentInfra, FileWriterInfra, KVStore, McpClientInfra, McpConfigManager, McpServerInfra,
    McpService, McpWait,
};
use forge_config::ForgeConfig;
use tokio::sync::{Mutex, RwLock, watch};
use tokio::time::Instant;

use crate::mcp::tool::McpExecutor;

/// Returns the start of the names of all tools of a server.
pub(super) fn mcp_tool_prefix(server_name: &ServerName) -> String {
    format!("mcp_{}_tool_", ToolName::sanitized(server_name))
}

fn generate_mcp_tool_name(server_name: &ServerName, tool_name: &ToolName) -> ToolName {
    let tool_name = tool_name.clone().into_sanitized();
    ToolName::new(format!("{}{tool_name}", mcp_tool_prefix(server_name)))
}

/// How long a chat waits for the servers, counted from the moment when
/// connecting starts.
const BRIEF_WAIT: Duration = Duration::from_secs(2);

/// Part of the key of the stored list. Lists of older versions can miss tools
/// or have errors with private values, so they are not used.
const STORED_LIST_VERSION: &str = "mcp-servers-3";

pub struct ForgeMcpService<M, I, C> {
    tools: Arc<RwLock<HashMap<ToolName, ToolHolder<McpExecutor<C>>>>>,
    failed_servers: Arc<RwLock<HashMap<ServerName, String>>>,
    previous_config_hash: Arc<Mutex<u64>>,
    connecting: Arc<RwLock<Connecting>>,
    init_lock: Arc<Mutex<()>>,
    session_servers: Vec<ServerName>,
    manager: Arc<M>,
    infra: Arc<I>,
}

// Not derived, because that would need `Clone` for `M`, `I` and `C`
impl<M, I, C> Clone for ForgeMcpService<M, I, C> {
    fn clone(&self) -> Self {
        Self {
            tools: self.tools.clone(),
            failed_servers: self.failed_servers.clone(),
            previous_config_hash: self.previous_config_hash.clone(),
            connecting: self.connecting.clone(),
            init_lock: self.init_lock.clone(),
            session_servers: self.session_servers.clone(),
            manager: self.manager.clone(),
            infra: self.infra.clone(),
        }
    }
}

#[derive(Clone)]
struct ToolHolder<T> {
    definition: ToolDefinition,
    executable: T,
    server_name: String,
}

/// Progress of the task that connects the servers. The task owns the sender, so
/// the channel is closed when the task has ended.
#[derive(Clone)]
struct Connecting {
    pending: watch::Receiver<HashSet<ServerName>>,
    started: Instant,
}

impl Connecting {
    /// Returns the progress to share, and the sender for the task.
    fn new(pending: HashSet<ServerName>) -> (Self, watch::Sender<HashSet<ServerName>>) {
        let (sender, pending) = watch::channel(pending);
        (Self { pending, started: Instant::now() }, sender)
    }

    fn is_finished(&self) -> bool {
        self.pending.has_changed().is_err()
    }

    /// Waits until the task has ended.
    async fn all(mut self) {
        // Fails when the channel is closed, which is the end of the task
        let _ = self.pending.wait_for(|_| false).await;
    }

    /// Waits until the task has ended, but not longer than [`BRIEF_WAIT`] after
    /// its start.
    async fn briefly(self) {
        let deadline = self.started + BRIEF_WAIT;
        let _ = tokio::time::timeout_at(deadline, self.all()).await;
    }

    /// Waits until the server is connected or has failed.
    async fn server(mut self, name: &ServerName) {
        let _ = self
            .pending
            .wait_for(|pending| !pending.contains(name))
            .await;
    }
}

impl<M, I, C> ForgeMcpService<M, I, C>
where
    M: McpConfigManager + 'static,
    I: McpServerInfra + KVStore + EnvironmentInfra<Config = ForgeConfig> + FileWriterInfra,
    C: McpClientInfra + Clone,
    C: From<<I as McpServerInfra>::Client>,
{
    pub fn new(manager: Arc<M>, infra: Arc<I>) -> Self {
        Self {
            tools: Default::default(),
            failed_servers: Default::default(),
            previous_config_hash: Arc::new(Mutex::new(Default::default())),
            connecting: Arc::new(RwLock::new(Connecting::new(HashSet::new()).0)),
            init_lock: Arc::new(Mutex::new(())),
            session_servers: Vec::new(),
            manager,
            infra,
        }
    }

    /// Sets the names of the servers that only this session uses. With them the
    /// list of tools is never read from or written to the store, and every
    /// chat waits for them.
    pub fn session_servers(mut self, names: Vec<ServerName>) -> Self {
        self.session_servers = names;
        self
    }

    async fn is_config_modified(&self, config: &McpConfig) -> bool {
        *self.previous_config_hash.lock().await != config.cache_key()
    }

    async fn insert_clients(&self, server_name: &ServerName, client: Arc<C>) -> anyhow::Result<()> {
        let tools = client.list().await?;

        let mut tool_map = self.tools.write().await;

        for mut tool in tools.into_iter() {
            let actual_name = tool.name.clone();
            let server = McpExecutor::new(actual_name, client.clone())?;
            let generated_name = generate_mcp_tool_name(server_name, &tool.name);

            tool.name = generated_name.clone();

            tool_map.insert(
                generated_name,
                ToolHolder {
                    definition: tool,
                    executable: server,
                    server_name: server_name.to_string(),
                },
            );
        }

        Ok(())
    }

    async fn connect(
        &self,
        server_name: &ServerName,
        config: McpServerConfig,
    ) -> anyhow::Result<()> {
        let env_vars = self.infra.get_env_vars();
        let environment = self.infra.get_environment();
        let client = self.infra.connect(config, &env_vars, &environment).await?;
        let client = Arc::new(C::from(client));
        self.insert_clients(server_name, client).await?;

        Ok(())
    }

    /// Returns the progress of the current or last connecting task.
    async fn connecting(&self) -> Connecting {
        self.connecting.read().await.clone()
    }

    /// Starts connecting the servers if the configuration is new or has
    /// changed. Does not wait for the servers.
    async fn ensure_mcp_initialized(&self) -> anyhow::Result<()> {
        let raw_mcp = self.manager.read_mcp_config(None).await?;

        // Without a change this ends before the lock is needed
        while self.is_config_modified(&raw_mcp).await {
            // Serialise concurrent initialisations so only one caller runs
            // update_mcp at a time
            let guard = self.init_lock.lock().await;

            // Double-check under the lock: a concurrent caller may have already
            // updated
            if !self.is_config_modified(&raw_mcp).await {
                break;
            }

            // A task for the previous configuration still fills the maps
            let connecting = self.connecting().await;
            if !connecting.is_finished() {
                drop(guard);
                connecting.all().await;
                continue;
            }

            // Apply the trust gate. The prompt was already shown at startup via
            // init_mcp, so on first tool use the user's saved decision is
            // applied.
            let trusted_mcp = self.manager.read_trusted_mcp_config().await?;

            // Remember the hash of the raw config, because is_config_modified
            // compares against it. With the trusted one, every call would
            // reconnect all servers after a project config was rejected.
            self.update_mcp(trusted_mcp, raw_mcp.cache_key()).await;
            break;
        }

        Ok(())
    }

    /// Starts a task that connects all servers. Needs `init_lock` and the end
    /// of the previous task.
    async fn update_mcp(&self, mcp: McpConfig, new_hash: u64) {
        self.clear().await;

        let list_key = stored_list_key(&mcp);
        let servers: Vec<_> = mcp
            .mcp_servers
            .into_iter()
            .filter(|(_, server)| !server.is_disabled())
            .collect();
        let (connecting, sender) =
            Connecting::new(servers.iter().map(|(name, _)| name.clone()).collect());

        // The hash comes last: whoever sees it must also see the new progress,
        // or it would look for tools without waiting for them.
        *self.connecting.write().await = connecting;
        *self.previous_config_hash.lock().await = new_hash;

        let service = self.clone();
        tokio::spawn(async move {
            let connections = servers.into_iter().map(|(name, server)| {
                let (service, sender) = (&service, &sender);
                async move {
                    let result = service
                        .connect(&name, server)
                        .await
                        .context(format!("Failed to initiate MCP server: {name}"));
                    if let Err(error) = result {
                        // Debug formatting shows the full error chain
                        let mut failures = service.failed_servers.write().await;
                        failures.insert(name.clone(), format!("{error:?}"));
                    }
                    sender.send_modify(|pending| {
                        pending.remove(&name);
                    });
                }
            });
            futures::future::join_all(connections).await;

            if let Err(error) = service.store_list(&list_key).await {
                tracing::warn!(error = ?error, "Failed to store the list of MCP tools");
            }
            // Dropping the sender here reports the end of the task
        });
    }

    /// Stores the complete list. Keeps a list that is already stored, because a
    /// server that is down for a moment must not remove its tools from it.
    async fn store_list(&self, key: &(&'static str, u64)) -> anyhow::Result<()> {
        if self.session_servers.is_empty()
            && self.infra.cache_get::<_, McpServers>(key).await?.is_none()
        {
            self.infra.cache_set(key, &self.current().await).await?;
        }
        Ok(())
    }

    /// Returns the tools and failures of the servers that are done.
    async fn current(&self) -> McpServers {
        let tools = self.tools.read().await;
        let mut grouped_tools = std::collections::HashMap::new();

        for tool in tools.values() {
            grouped_tools
                .entry(ServerName::from(tool.server_name.clone()))
                .or_insert_with(Vec::new)
                .push(tool.definition.clone());
        }

        let failures = self.failed_servers.read().await.clone();

        McpServers::new(grouped_tools, failures)
    }

    async fn clear(&self) {
        self.tools.write().await.clear();
        self.failed_servers.write().await.clear();
    }

    async fn call(&self, server: &ServerName, call: ToolCallFull) -> anyhow::Result<ToolOutput> {
        // Ensure MCP connections are initialized before calling tools
        self.ensure_mcp_initialized().await?;
        self.connecting().await.server(server).await;

        // Try exact match first, then fall back to legacy-format lookup for
        // tool calls arriving in the Claude Code `mcp__{server}__{tool}`
        // format. The lock ends here, because other servers may still add their
        // tools during the call.
        let tool = {
            let tools = self.tools.read().await;
            tools
                .get(&call.name)
                .or_else(|| call.name.to_legacy_mcp_name().and_then(|n| tools.get(&n)))
                .map(|tool| tool.executable.clone())
        };

        match tool {
            Some(tool) => tool.call_tool(call.arguments.parse()?).await,
            None => match self.failed_servers.read().await.get(server) {
                Some(failure) => Err(anyhow::anyhow!(failure.clone())),
                None => Err(anyhow::anyhow!("Tool not found")),
            },
        }
    }

    /// Cuts a text that is longer than `limit` characters and saves all of it
    /// to a file, which the text then names.
    async fn shorten(&self, text: String, limit: usize) -> String {
        if text.chars().nth(limit).is_none() {
            return text;
        }
        match self.infra.write_temp("forge_mcp_", ".txt", &text).await {
            Ok(path) => format!(
                "{}\n\n[Cut after {limit} characters. The full text is in {}. If its lines are \
                 very long, use the shell to search it, because the read tool cuts them.]",
                text.chars().take(limit).collect::<String>(),
                path.display()
            ),
            Err(error) => {
                tracing::warn!(error = ?error, "Failed to save a long MCP result");
                format!("{text}\n\n[This long text could not be saved to a file.]")
            }
        }
    }

    /// Refresh the MCP cache by clearing cached data.
    /// Does NOT eagerly connect to servers - connections happen lazily
    /// when list() or call() is invoked, avoiding interactive OAuth during
    /// reload.
    async fn refresh_cache(&self) -> anyhow::Result<()> {
        loop {
            // Hold init_lock so that no new task starts while the maps are
            // cleared, and wait for a running one, which still fills them.
            let guard = self.init_lock.lock().await;
            let connecting = self.connecting().await;
            if !connecting.is_finished() {
                drop(guard);
                connecting.all().await;
                continue;
            }
            // Clear the infra cache and reset config hash to force re-init on
            // next access
            self.infra.cache_clear().await?;
            *self.previous_config_hash.lock().await = Default::default();
            self.clear().await;
            return Ok(());
        }
    }
}

/// Returns the key of the stored list. It depends on the trusted servers only,
/// so a list from before a rejection is not found.
fn stored_list_key(trusted: &McpConfig) -> (&'static str, u64) {
    (STORED_LIST_VERSION, trusted.cache_key())
}

#[async_trait::async_trait]
impl<M, I, C> McpService for ForgeMcpService<M, I, C>
where
    M: McpConfigManager + 'static,
    I: McpServerInfra + KVStore + EnvironmentInfra<Config = ForgeConfig> + FileWriterInfra,
    C: McpClientInfra + Clone,
    C: From<<I as McpServerInfra>::Client>,
{
    async fn get_mcp_servers(&self, wait: McpWait) -> anyhow::Result<McpServers> {
        // Apply the trust gate before computing the cache key so that rejected
        // servers are excluded. Using the raw config hash would allow a stale
        // KV cache entry (populated before a rejection) to be returned,
        // bypassing the trust gate entirely and leaking rejected tools
        // into requests.
        let trusted_mcp = self.manager.read_trusted_mcp_config().await?;

        // Check if cache is valid (exists and not expired)
        let key = stored_list_key(&trusted_mcp);
        if self.session_servers.is_empty()
            && let Some(cache) = self.infra.cache_get::<_, McpServers>(&key).await?
        {
            return Ok(cache);
        }

        self.ensure_mcp_initialized().await?;
        let connecting = self.connecting().await;
        match wait {
            McpWait::All => connecting.all().await,
            McpWait::Briefly => {
                for name in &self.session_servers {
                    connecting.clone().server(name).await;
                }
                connecting.briefly().await
            }
        }
        Ok(self.current().await)
    }

    async fn execute_mcp(
        &self,
        server: &ServerName,
        call: ToolCallFull,
    ) -> anyhow::Result<ToolOutput> {
        let limit = self.infra.get_config()?.max_fetch_chars;
        match self.call(server, call).await {
            Ok(mut output) => {
                for value in &mut output.values {
                    if let ToolValue::Text(text) = value {
                        *text = self.shorten(std::mem::take(text), limit).await;
                    }
                }
                Ok(output)
            }
            Err(error) => {
                let text = format!("{error:#}");
                let shortened = self.shorten(text.clone(), limit).await;
                // A short error keeps its chain of causes
                Err(if shortened == text {
                    error
                } else {
                    anyhow::anyhow!(shortened)
                })
            }
        }
    }

    async fn reload_mcp(&self) -> anyhow::Result<()> {
        self.refresh_cache().await
    }

    async fn init_mcp(&self) -> anyhow::Result<()> {
        // Run the trust gate prompt at startup so the user's decision is
        // captured before any tool use. The result is intentionally
        // discarded — servers are NOT connected here. Connections
        // remain lazy and happen on first tool use
        // via ensure_mcp_initialized.
        let _ = self.manager.read_trusted_mcp_config().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use fake::{Fake, Faker};
    use forge_app::domain::{
        ConfigOperation, Environment, Image, McpConfig, McpServerConfig, McpServers, Scope,
        ServerName, ToolCallFull, ToolDefinition, ToolName, ToolOutput, ToolValue,
    };
    use forge_app::{
        EnvironmentInfra, FileWriterInfra, KVStore, McpClientInfra, McpConfigManager,
        McpServerInfra, McpService, McpWait,
    };
    use forge_config::ForgeConfig;
    use pretty_assertions::assert_eq;
    use serde::de::DeserializeOwned;
    use tokio::time::Instant;

    use super::{Context, ForgeMcpService, generate_mcp_tool_name, stored_list_key};

    // ── Mock MCP client ──────────────────────────────────────────────────────

    /// Answers calls with `output`, or with an error if there is none.
    #[derive(Clone)]
    struct MockMcpClient {
        output: Option<ToolOutput>,
    }

    #[async_trait::async_trait]
    impl McpClientInfra for MockMcpClient {
        async fn list(&self) -> anyhow::Result<Vec<ToolDefinition>> {
            Ok(vec![ToolDefinition::new("test_tool")])
        }

        async fn call(
            &self,
            _tool_name: &ToolName,
            _input: serde_json::Value,
        ) -> anyhow::Result<ToolOutput> {
            self.output.clone().context("x".repeat(30))
        }
    }

    // ── Mock config manager ──────────────────────────────────────────────────

    /// Has the trusted servers, and optionally one rejected server that only
    /// the raw config contains.
    struct MockMcpManager {
        trusted: McpConfig,
        rejected: bool,
    }

    impl MockMcpManager {
        /// Every server has its command as its name.
        fn new(commands: &[&str]) -> Self {
            let mcp_servers = commands
                .iter()
                .map(|command| {
                    let server = McpServerConfig::new_stdio(*command, vec![], None);
                    (ServerName::from(command.to_string()), server)
                })
                .collect();
            Self { trusted: McpConfig { mcp_servers }, rejected: false }
        }

        fn rejected(mut self) -> Self {
            self.rejected = true;
            self
        }
    }

    #[async_trait::async_trait]
    impl McpConfigManager for MockMcpManager {
        async fn read_mcp_config(&self, _scope: Option<&Scope>) -> anyhow::Result<McpConfig> {
            let mut config = self.trusted.clone();
            if self.rejected {
                config.mcp_servers.insert(
                    ServerName::from("rejected-server".to_string()),
                    McpServerConfig::new_stdio("false", vec![], None),
                );
            }
            Ok(config)
        }

        async fn write_mcp_config(
            &self,
            _config: &McpConfig,
            _scope: &Scope,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn set_user_mcp_server_disable(
            &self,
            _name: &ServerName,
            _disable: bool,
        ) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn read_trusted_mcp_config(&self) -> anyhow::Result<McpConfig> {
            Ok(self.trusted.clone())
        }
    }

    // ── Mock infrastructure ──────────────────────────────────────────────────

    #[derive(Clone)]
    struct MockInfra {
        connections: Arc<AtomicUsize>,
        stored: Arc<Mutex<HashMap<u64, serde_json::Value>>>,
        files: Arc<Mutex<Vec<String>>>,
        output: Option<ToolOutput>,
        disk_full: bool,
    }

    impl MockInfra {
        fn new(output: Option<ToolOutput>) -> Self {
            Self {
                connections: Default::default(),
                stored: Default::default(),
                files: Default::default(),
                output,
                disk_full: false,
            }
        }

        fn disk_full(mut self) -> Self {
            self.disk_full = true;
            self
        }
    }

    impl Default for MockInfra {
        fn default() -> Self {
            Self::new(Some(ToolOutput::text("mock result")))
        }
    }

    fn hash_of(key: &impl Hash) -> u64 {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    }

    #[async_trait::async_trait]
    impl FileWriterInfra for MockInfra {
        async fn write(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn append(&self, _path: &Path, _contents: Bytes) -> anyhow::Result<()> {
            unimplemented!()
        }

        async fn write_temp(
            &self,
            _prefix: &str,
            _ext: &str,
            content: &str,
        ) -> anyhow::Result<PathBuf> {
            anyhow::ensure!(!self.disk_full, "Disk full");
            self.files.lock().unwrap().push(content.to_string());
            Ok(PathBuf::from("/tmp/result.txt"))
        }
    }

    #[async_trait::async_trait]
    impl McpServerInfra for MockInfra {
        type Client = MockMcpClient;

        async fn connect(
            &self,
            config: McpServerConfig,
            _env_vars: &BTreeMap<String, String>,
            _environment: &Environment,
        ) -> anyhow::Result<MockMcpClient> {
            self.connections.fetch_add(1, Ordering::SeqCst);
            match config {
                McpServerConfig::Stdio(server) if server.command == "slow" => {
                    tokio::time::sleep(Duration::from_secs(5)).await
                }
                McpServerConfig::Stdio(server) if server.command == "broken" => {
                    anyhow::bail!("No such program")
                }
                _ => {}
            }
            Ok(MockMcpClient { output: self.output.clone() })
        }
    }

    #[async_trait::async_trait]
    impl KVStore for MockInfra {
        async fn cache_get<K, V>(&self, key: &K) -> anyhow::Result<Option<V>>
        where
            K: std::hash::Hash + Sync,
            V: serde::Serialize + DeserializeOwned + Send,
        {
            let stored = self.stored.lock().unwrap().get(&hash_of(key)).cloned();
            Ok(stored.map(serde_json::from_value).transpose()?)
        }

        async fn cache_set<K, V>(&self, key: &K, value: &V) -> anyhow::Result<()>
        where
            K: std::hash::Hash + Sync,
            V: serde::Serialize + Sync,
        {
            let value = serde_json::to_value(value)?;
            self.stored.lock().unwrap().insert(hash_of(key), value);
            Ok(())
        }

        async fn cache_clear(&self) -> anyhow::Result<()> {
            self.stored.lock().unwrap().clear();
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
            Faker.fake()
        }

        fn get_config(&self) -> anyhow::Result<ForgeConfig> {
            Ok(ForgeConfig { max_fetch_chars: 20, ..Default::default() })
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            Ok(())
        }
    }

    // ── Fixture ──────────────────────────────────────────────────────────────

    type TestService = ForgeMcpService<MockMcpManager, MockInfra, MockMcpClient>;

    fn fixture(commands: &[&str], infra: &MockInfra) -> TestService {
        ForgeMcpService::new(
            Arc::new(MockMcpManager::new(commands)),
            Arc::new(infra.clone()),
        )
    }

    /// Calls the tool of a server.
    async fn call(service: &TestService, server: &str) -> anyhow::Result<ToolOutput> {
        let name = ToolName::new(format!("mcp_{server}_tool_test_tool"));
        service
            .execute_mcp(&server.to_string().into(), ToolCallFull::new(name))
            .await
    }

    /// Returns the names of the servers that have tools.
    fn with_tools(servers: &McpServers) -> Vec<String> {
        let mut names: Vec<_> = servers
            .get_servers()
            .keys()
            .map(|n| n.to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_generate_mcp_tool_name_uses_legacy_format() {
        let fixture = ServerName::from("hugging-face".to_string());
        let actual = generate_mcp_tool_name(&fixture, &ToolName::new("read-channel"));
        let expected = ToolName::new("mcp_hugging_face_tool_read_channel");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_generate_mcp_tool_name_sanitizes_server_and_tool_names() {
        let fixture = ServerName::from("claude.ai Slack".to_string());
        let actual = generate_mcp_tool_name(&fixture, &ToolName::new("Add comment"));
        let expected = ToolName::new("mcp_claude_ai_slack_tool_add_comment");
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_to_legacy_mcp_name_converts_claude_code_format() {
        let actual = ToolName::new("mcp__github__create_issue").to_legacy_mcp_name();
        let expected = Some(ToolName::new("mcp_github_tool_create_issue"));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_to_legacy_mcp_name_converts_multipart_server_name() {
        let actual = ToolName::new("mcp__hugging_face__read_channel").to_legacy_mcp_name();
        let expected = Some(ToolName::new("mcp_hugging_face_tool_read_channel"));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_to_legacy_mcp_name_returns_none_for_non_mcp_tools() {
        let actual = ToolName::new("read").to_legacy_mcp_name();
        assert_eq!(actual, None);
    }

    #[test]
    fn test_to_legacy_mcp_name_returns_none_for_legacy_format() {
        // Already in legacy format — should not double-convert
        let actual = ToolName::new("mcp_github_tool_create_issue").to_legacy_mcp_name();
        assert_eq!(actual, None);
    }

    #[tokio::test]
    async fn test_rejected_server_does_not_cause_reconnects() {
        let infra = MockInfra::default();
        let fixture: TestService = ForgeMcpService::new(
            Arc::new(MockMcpManager::new(&["echo"]).rejected()),
            Arc::new(infra.clone()),
        );

        call(&fixture, "echo").await.unwrap();
        call(&fixture, "echo").await.unwrap();

        let actual = infra.connections.load(Ordering::SeqCst);
        let expected = 1;
        assert_eq!(actual, expected);
    }

    // ── Concurrent initialisation test ──────────────────────────────────────

    /// Verify that two concurrent callers of `get_mcp_servers` do not race:
    /// after both futures settle, every registered tool must be callable
    /// without a "Tool not found" error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_concurrent_init_does_not_race() {
        let service = fixture(&["echo"], &MockInfra::default());

        let s1 = service.clone();
        let s2 = service.clone();
        let (r1, r2) = tokio::join!(
            s1.get_mcp_servers(McpWait::All),
            s2.get_mcp_servers(McpWait::All)
        );
        assert_eq!(with_tools(&r1.unwrap()), vec!["echo"]);
        assert_eq!(with_tools(&r2.unwrap()), vec!["echo"]);

        let actual = call(&service, "echo").await.unwrap();
        let expected = ToolOutput::text("mock result");
        assert_eq!(actual, expected);
    }

    // ── Slow servers ─────────────────────────────────────────────────────────

    #[tokio::test(start_paused = true)]
    async fn test_slow_server_is_in_a_later_list() {
        let infra = MockInfra::default();
        let fixture = fixture(&["echo", "slow"], &infra);
        let start = Instant::now();

        let first = fixture.get_mcp_servers(McpWait::Briefly).await.unwrap();
        let waited = start.elapsed().as_secs();
        let stored_early = infra.stored.lock().unwrap().len();
        tokio::time::sleep(Duration::from_secs(4)).await;
        let second = fixture.get_mcp_servers(McpWait::Briefly).await.unwrap();
        let stored_late = infra.stored.lock().unwrap().len();

        let actual = (
            with_tools(&first),
            waited,
            stored_early,
            with_tools(&second),
            stored_late,
        );
        let expected = (
            vec!["echo".to_string()],
            2,
            0,
            vec!["echo".to_string(), "slow".to_string()],
            1,
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_chat_waits_for_servers_of_the_session_and_ignores_the_store() {
        let infra = MockInfra::default();
        let fixture = fixture(&["fast", "slow"], &infra)
            .session_servers(vec![ServerName::from("slow".to_string())]);
        let key = stored_list_key(&fixture.manager.read_trusted_mcp_config().await.unwrap());
        let list = McpServers::default();
        infra.cache_set(&key, &list).await.unwrap();

        let servers = fixture.get_mcp_servers(McpWait::Briefly).await.unwrap();
        fixture.connecting().await.all().await;

        let stored = infra.cache_get::<_, McpServers>(&key).await.unwrap();
        let actual = (with_tools(&servers), stored.map(|list| with_tools(&list)));
        let expected = (vec!["fast".to_string(), "slow".to_string()], Some(vec![]));
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_waiting_for_all_includes_slow_and_failed_servers() {
        let fixture = fixture(&["broken", "echo", "slow"], &MockInfra::default());

        let servers = fixture.get_mcp_servers(McpWait::All).await.unwrap();

        let failed: Vec<_> = servers
            .get_failures()
            .keys()
            .map(|n| n.to_string())
            .collect();
        let actual = (with_tools(&servers), failed);
        let expected = (
            vec!["echo".to_string(), "slow".to_string()],
            vec!["broken".to_string()],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_call_waits_only_for_its_own_server() {
        let fixture = fixture(&["broken", "echo", "slow"], &MockInfra::default());
        let start = Instant::now();

        let fast = call(&fixture, "echo").await.unwrap();
        let after_fast = start.elapsed().as_secs();
        let failed = call(&fixture, "broken").await.is_err();
        let after_failed = start.elapsed().as_secs();
        let slow = call(&fixture, "slow").await.unwrap();
        let after_slow = start.elapsed().as_secs();

        let actual = (fast, after_fast, failed, after_failed, slow, after_slow);
        let output = ToolOutput::text("mock result");
        let expected = (output.clone(), 0, true, 0, output, 5);
        assert_eq!(actual, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_reload_while_connecting_connects_again() {
        let infra = MockInfra::default();
        let fixture = fixture(&["echo", "slow"], &infra);

        fixture.get_mcp_servers(McpWait::Briefly).await.unwrap();
        fixture.reload_mcp().await.unwrap();
        let stored = infra.stored.lock().unwrap().len();
        let servers = fixture.get_mcp_servers(McpWait::All).await.unwrap();

        let connections = infra.connections.load(Ordering::SeqCst);
        let actual = (stored, with_tools(&servers), connections);
        let expected = (0, vec!["echo".to_string(), "slow".to_string()], 4);
        assert_eq!(actual, expected);
    }

    // ── Long results ─────────────────────────────────────────────────────────

    const NOTE: &str = "\n\n[Cut after 20 characters. The full text is in /tmp/result.txt. If \
                        its lines are very long, use the shell to search it, because the read \
                        tool cuts them.]";

    #[tokio::test]
    async fn test_long_result_is_cut_and_saved() {
        let image = ToolValue::Image(Image::new_base64("a".repeat(30), "image/png"));
        let text = "ż".repeat(21);
        let output = ToolOutput {
            is_error: true,
            values: vec![ToolValue::Text(text.clone()), image.clone()],
        };
        let infra = MockInfra::new(Some(output));

        let output = call(&fixture(&["echo"], &infra), "echo").await.unwrap();

        let actual = (output, infra.files.lock().unwrap().clone());
        let short = ToolValue::Text(format!("{}{NOTE}", "ż".repeat(20)));
        let expected = (
            ToolOutput { is_error: true, values: vec![short, image] },
            vec![text],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_long_error_is_cut_and_saved() {
        let infra = MockInfra::new(None);

        let error = call(&fixture(&["echo"], &infra), "echo").await.unwrap_err();

        let actual = (error.to_string(), infra.files.lock().unwrap().clone());
        let expected = (format!("{}{NOTE}", "x".repeat(20)), vec!["x".repeat(30)]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_long_result_stays_whole_if_it_cannot_be_saved() {
        let text = "x".repeat(30);
        let infra = MockInfra::new(Some(ToolOutput::text(&text))).disk_full();

        let actual = call(&fixture(&["echo"], &infra), "echo").await.unwrap();

        let note = "[This long text could not be saved to a file.]";
        let expected = ToolOutput::text(format!("{text}\n\n{note}"));
        assert_eq!(actual, expected);
    }
}
