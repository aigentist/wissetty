use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock, RwLock};

use anyhow::Context as _;
use backon::{ExponentialBuilder, Retryable};
use bstr::ByteSlice;
use forge_app::McpClientInfra;
use forge_domain::{
    Environment, Image, McpHttpServer, McpOAuthConfig, McpOAuthSetting, McpProtocolVersion,
    McpServerConfig, ToolDefinition, ToolName, ToolOutput,
};
use http::{HeaderName, HeaderValue};
use rmcp::RoleClient;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, ContentBlock, ErrorCode, Implementation,
    InitializeRequestParams, ProtocolVersion, ResourceContents,
};
use rmcp::service::{ClientInitializeError, ClientLifecycleMode, ClientServiceExt, RunningService};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationMetadata, AuthorizationSession, CredentialStore,
    OAuthClientConfig, StoredCredentials,
};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{
    AuthorizationRequest, IntoTransport, StreamableHttpClientTransport, TokioChildProcess,
};
use schemars::Schema;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::auth::McpTokenStorage;
use crate::error::Error;
use crate::mcp_redaction::McpRedaction;

const VERSION: &str = match option_env!("APP_VERSION") {
    Some(val) => val,
    None => env!("CARGO_PKG_VERSION"),
};

/// Redirect URI used when the server configuration does not set one.
const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:8765/callback";

type RmcpClient = RunningService<RoleClient, InitializeRequestParams>;

#[derive(Clone)]
pub struct ForgeMcpClient {
    client: Arc<RwLock<Option<Arc<RmcpClient>>>>,
    config: McpServerConfig,
    env_vars: BTreeMap<String, String>,
    environment: Environment,
    resolved_config: Arc<OnceLock<anyhow::Result<McpServerConfig>>>,
    /// Token of the connection. The stored one can change or be removed while
    /// the connection still uses it.
    used_token: Arc<RwLock<Option<String>>>,
}

impl ForgeMcpClient {
    pub fn new(
        config: McpServerConfig,
        env_vars: &BTreeMap<String, String>,
        environment: Environment,
    ) -> Self {
        Self {
            client: Default::default(),
            config,
            env_vars: env_vars.clone(),
            environment,
            resolved_config: Arc::new(OnceLock::new()),
            used_token: Default::default(),
        }
    }

    /// Gets the resolved configuration, lazily initializing templates if needed
    fn get_resolved_config(&self) -> anyhow::Result<&McpServerConfig> {
        self.resolved_config
            .get_or_init(|| match &self.config {
                McpServerConfig::Http(http) => {
                    resolve_http_templates(http.clone(), &self.env_vars).map(McpServerConfig::Http)
                }
                x => Ok(x.clone()),
            })
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// Returns what hides the configuration of this server and the tokens of
    /// its stored login.
    async fn redaction(&self) -> McpRedaction {
        let config = self.get_resolved_config().unwrap_or(&self.config);
        let mut redaction = McpRedaction::new(config);
        if let Ok(token) = self.used_token.read()
            && let Some(token) = token.as_ref()
        {
            redaction.add(token);
        }
        if let McpServerConfig::Http(http) = config {
            let storage = McpTokenStorage::new(http.url.clone(), self.environment.clone());
            if let Ok(Some(entry)) = storage.load_credentials().await {
                redaction.add(&entry.tokens.access_token);
                if let Some(token) = &entry.tokens.refresh_token {
                    redaction.add(token);
                }
            }
        }
        redaction
    }

    fn client_info(&self) -> ClientConfig {
        ClientConfig::new(Default::default(), Implementation::new("Wissetty", VERSION))
    }

    /// Starts the MCP session with the protocol version of this server.
    ///
    /// # Errors
    /// Returns an error if the version is invalid or the server rejects the
    /// handshake. Unless the server asks for a login, the error then suggests
    /// setting `protocolVersion`.
    async fn handshake<T, E, A>(&self, transport: T) -> anyhow::Result<RmcpClient>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let version = self.config.protocol_version()?;
        let protocol_version = match version {
            McpProtocolVersion::V2024_11_05 => ProtocolVersion::V_2024_11_05,
            McpProtocolVersion::V2025_03_26 => ProtocolVersion::V_2025_03_26,
            McpProtocolVersion::V2025_06_18 => ProtocolVersion::V_2025_06_18,
            McpProtocolVersion::V2025_11_25 => ProtocolVersion::V_2025_11_25,
            McpProtocolVersion::V2026_07_28 => ProtocolVersion::V_2026_07_28,
        };
        let lifecycle = match version {
            McpProtocolVersion::V2026_07_28 => {
                ClientLifecycleMode::Discover { preferred_versions: vec![protocol_version.clone()] }
            }
            _ => ClientLifecycleMode::Initialize,
        };

        self.client_info()
            .with_protocol_version(protocol_version)
            .serve_with_lifecycle(transport, lifecycle)
            .await
            .map_err(|error| {
                let is_auth_error = is_auth_error(&error);
                let error = anyhow::Error::new(error);
                if is_auth_error {
                    return error;
                }
                error.context(format!(
                    "MCP handshake with protocol version {version} failed. If the server does \
                     not support this version, set 'protocolVersion' for it in .mcp.json to one \
                     of: {}",
                    McpProtocolVersion::allowed_values()
                ))
            })
    }

    /// Connects to the MCP server. If `force` is true, it will reconnect even
    /// if already connected.
    async fn connect(&self) -> anyhow::Result<Arc<RmcpClient>> {
        if let Some(client) = self.get_client() {
            Ok(client.clone())
        } else {
            let client = self
                .within_connect_timeout(self.create_connection())
                .await?;
            self.set_client(client.clone());
            Ok(client.clone())
        }
    }

    /// Stops the work when the connect limit of this server is over.
    ///
    /// # Errors
    /// Returns the error of the work, or one that names `connectTimeout` if
    /// the limit is over.
    async fn within_connect_timeout<T>(
        &self,
        work: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        let limit = self.config.connect_timeout();
        tokio::time::timeout(limit, work).await.map_err(|_| {
            anyhow::anyhow!(
                "Connecting to the MCP server took longer than {} seconds. To allow more time, \
                 set 'connectTimeout' for it in .mcp.json.",
                limit.as_secs()
            )
        })?
    }

    fn get_client(&self) -> Option<Arc<RmcpClient>> {
        self.client.read().ok().and_then(|guard| guard.clone())
    }

    fn set_client(&self, client: Arc<RmcpClient>) {
        if let Ok(mut guard) = self.client.write() {
            *guard = Some(client);
        }
    }

    async fn create_connection(&self) -> anyhow::Result<Arc<RmcpClient>> {
        let config = self.get_resolved_config()?;
        // An invalid version must fail before a process starts or a request is
        // sent
        config.protocol_version()?;
        let client = match config {
            McpServerConfig::Stdio(stdio) => {
                let mut cmd = Command::new(stdio.command.clone());

                for (key, value) in &stdio.env {
                    cmd.env(key, value);
                }

                cmd.args(&stdio.args)
                    .current_dir(&self.environment.cwd)
                    .kill_on_drop(true);

                // Use builder pattern to capture stderr
                let (transport, stderr) = TokioChildProcess::builder(cmd)
                    .stderr(std::process::Stdio::piped())
                    .spawn()?;

                // Spawn a task to drain stderr to prevent buffer overflow
                // If stderr fills up, the child process will block
                if let Some(stderr) = stderr {
                    let redaction = McpRedaction::new(config);
                    tokio::spawn(async move {
                        let mut reader = BufReader::new(stderr).lines();
                        while let Ok(Some(line)) = reader.next_line().await {
                            tracing::warn!("MCP server stderr: {}", redaction.text(&line));
                        }
                    });
                }
                Arc::new(self.handshake(transport).await?)
            }
            McpServerConfig::Http(http) => {
                // Check if OAuth is explicitly disabled
                if http.is_oauth_disabled() {
                    // OAuth explicitly disabled - only try standard connection
                    Arc::new(self.create_standard_http_connection(http).await?)
                } else if let Some(oauth_config) = http.oauth_config() {
                    // OAuth explicitly configured - use it directly
                    // Do NOT allow interactive auth during normal connection
                    self.create_oauth_connection(http, oauth_config).await?
                } else {
                    // Auto-detect: try standard first, fall back to OAuth on
                    // auth errors
                    match self.create_standard_http_connection(http).await {
                        Ok(client) => Arc::new(client),
                        Err(e) => {
                            if e.downcast_ref().is_some_and(is_auth_error) {
                                tracing::info!(
                                    "Standard connection failed with auth error, trying stored credentials"
                                );
                                // Try OAuth with stored credentials
                                // (non-interactive)
                                // If stored credentials exist, use them;
                                // otherwise error
                                self.create_oauth_connection(http, &McpOAuthConfig::default())
                                    .await?
                            } else {
                                return Err(e);
                            }
                        }
                    }
                }
            }
        };

        Ok(client)
    }

    /// Create a standard HTTP connection without OAuth
    async fn create_standard_http_connection(
        &self,
        http: &McpHttpServer,
    ) -> anyhow::Result<RmcpClient> {
        let config = StreamableHttpClientTransportConfig::with_uri(http.url.clone())
            .custom_headers(build_header_map(&http.headers));
        let transport = StreamableHttpClientTransport::from_config(config);
        self.handshake(transport).await
    }

    /// Connects with the OAuth credentials stored by `mcp login`, refreshing
    /// the access token when it has expired.
    ///
    /// # Errors
    /// Returns an error that asks for `mcp login` if there is no token or the
    /// server no longer accepts it, the reason if the token could not be read
    /// or refreshed, or the connection error itself.
    async fn create_oauth_connection(
        &self,
        http: &McpHttpServer,
        oauth: &McpOAuthConfig,
    ) -> anyhow::Result<Arc<RmcpClient>> {
        // Read before the refresh, which can replace or remove the tokens
        let redaction = self.redaction().await;
        match stored_access_token(&http.url, oauth, &self.environment).await {
            Ok(Some(token)) => {
                tracing::debug!("Using the stored or refreshed OAuth token");
                return self.connect_with_token(http, &token).await;
            }
            Ok(None) => tracing::info!("No stored credentials for the MCP server"),
            Err(e)
                if matches!(
                    e.downcast_ref::<AuthError>(),
                    Some(AuthError::AuthorizationRequired)
                ) =>
            {
                tracing::warn!("Stored credentials unusable: {:#}", redaction.error(&e))
            }
            Err(e) => {
                return Err(redaction.error(&e).context(
                    "Could not use the stored login for this MCP server. \
                     If this continues, run 'mcp login <name>' again.",
                ));
            }
        }

        Err(anyhow::anyhow!(
            "This MCP server requires authentication. Run 'mcp login <name>' to authenticate."
        ))
    }

    /// Connect to an MCP server using a bearer token and the custom headers.
    ///
    /// Leaves out a configured `Authorization`, because the token replaces it,
    /// and the headers that `rmcp` sets itself and refuses as custom ones.
    ///
    /// Uses StreamableHTTP transport only - does NOT fall back to SSE
    /// since SSE transport doesn't support auth headers in the same way.
    /// Auth errors are transport-independent so falling back to SSE
    /// with the same auth issue would be pointless.
    async fn connect_with_token(
        &self,
        http: &McpHttpServer,
        token: &str,
    ) -> anyhow::Result<Arc<RmcpClient>> {
        if let Ok(mut used) = self.used_token.write() {
            *used = Some(token.to_string());
        }
        let mut headers = build_header_map(&http.headers);
        headers.retain(|name, _| {
            !["authorization", "accept", "mcp-session-id", "last-event-id"].contains(&name.as_str())
        });
        let config = StreamableHttpClientTransportConfig::with_uri(http.url.clone())
            .custom_headers(headers)
            .auth_header(token);
        let transport = StreamableHttpClientTransport::from_config(config);
        Ok(Arc::new(self.handshake(transport).await?))
    }

    async fn list(&self) -> anyhow::Result<Vec<ToolDefinition>> {
        let client = self.connect().await?;
        // Reads all pages, and fails if there are more than 64
        let tools = client.list_all_tools().await?;
        Ok(tools
            .into_iter()
            .filter_map(|tool| {
                Some(
                    ToolDefinition::new(tool.name)
                        .description(tool.description.unwrap_or_default())
                        .input_schema(
                            serde_json::from_value::<Schema>(Value::Object(
                                tool.input_schema.as_ref().clone(),
                            ))
                            .ok()?,
                        ),
                )
            })
            .collect())
    }

    async fn call(&self, tool_name: &ToolName, input: &Value) -> anyhow::Result<ToolOutput> {
        let client = self.connect().await?;
        let result = client
            .call_tool({
                let mut params = CallToolRequestParams::new(Cow::Owned(tool_name.to_string()));
                if let Value::Object(args) = input {
                    params = params.with_arguments(args.clone());
                }
                params
            })
            .await?;

        tool_output(result)
    }

    async fn attempt_with_retry<T, F>(&self, call: impl Fn() -> F) -> anyhow::Result<T>
    where
        F: Future<Output = anyhow::Result<T>>,
    {
        call.retry(
            ExponentialBuilder::default()
                .with_max_times(5)
                .with_jitter(),
        )
        .when(|err| {
            let is_transport = err
                .downcast_ref::<rmcp::ServiceError>()
                .map(|e| {
                    matches!(
                        e,
                        rmcp::ServiceError::TransportSend(_) | rmcp::ServiceError::TransportClosed
                    )
                })
                .unwrap_or(false);

            if is_transport && let Ok(mut guard) = self.client.write() {
                guard.take();
            }

            is_transport
        })
        .await
    }
}

#[async_trait::async_trait]
impl McpClientInfra for ForgeMcpClient {
    async fn list(&self) -> anyhow::Result<Vec<ToolDefinition>> {
        let result = self
            .within_connect_timeout(self.attempt_with_retry(|| self.list()))
            .await;
        match result {
            Ok(tools) => Ok(tools),
            Err(error) => Err(self.redaction().await.error(&error)),
        }
    }

    async fn call(&self, tool_name: &ToolName, input: Value) -> anyhow::Result<ToolOutput> {
        let result = self
            .attempt_with_retry(|| self.call(tool_name, &input))
            .await;
        match result {
            Ok(output) if output.is_error => Ok(self.redaction().await.output(output)),
            Ok(output) => Ok(output),
            Err(error) => Err(self.redaction().await.error(&error)),
        }
    }
}

/// Converts the result of a tool call. All texts become one text before the
/// images.
///
/// # Errors
/// Returns an error if the result has a kind of content that is not known.
fn tool_output(result: CallToolResult) -> anyhow::Result<ToolOutput> {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    if result.content.is_empty() {
        texts.push(match result.structured_content {
            Some(value) => value.to_string(),
            None => "The tool returned no content.".to_string(),
        });
    }
    for content in result.content {
        match content {
            ContentBlock::Text(text) => texts.push(text.text),
            ContentBlock::Image(image) => images.push(ToolOutput::image(Image::new_base64(
                image.data,
                image.mime_type.as_str(),
            ))),
            ContentBlock::Resource(resource) => texts.push(match resource.resource {
                ResourceContents::TextResourceContents { uri, text, .. } => {
                    format!("Resource {uri}:\n{text}")
                }
                ResourceContents::BlobResourceContents { uri, mime_type, blob, .. } => format!(
                    "[Binary resource {uri} ({}, {} bytes) is not shown]",
                    mime_type.as_deref().unwrap_or("unknown type"),
                    decoded_size(&blob)
                ),
                _ => return Err(Error::UnsupportedMcpResponse("Resource").into()),
            }),
            ContentBlock::ResourceLink(link) => {
                texts.push(format!("Resource link {}: {}", link.name, link.uri))
            }
            ContentBlock::Audio(audio) => texts.push(format!(
                "[Audio ({}, {} bytes) is not shown]",
                audio.mime_type,
                decoded_size(&audio.data)
            )),
            _ => return Err(Error::UnsupportedMcpResponse("Unknown").into()),
        }
    }

    let text = (!texts.is_empty()).then(|| ToolOutput::text(texts.join("\n")));
    Ok(ToolOutput::from(text.into_iter().chain(images))
        .is_error(result.is_error.unwrap_or_default()))
}

/// Returns the number of bytes in Base64 data.
fn decoded_size(base64: &str) -> usize {
    base64.trim_end_matches('=').len() * 3 / 4
}

/// Returns true if the server refused the handshake because a login is needed.
/// A rejected protocol version is never such an error, whatever its text says.
fn is_auth_error(error: &ClientInitializeError) -> bool {
    match error {
        ClientInitializeError::NoCompatibleProtocolVersion { .. } => return false,
        ClientInitializeError::JsonRpcError(data)
            if data.code == ErrorCode::UNSUPPORTED_PROTOCOL_VERSION =>
        {
            return false;
        }
        _ => {}
    }

    let text = error.to_string().to_lowercase();
    text.contains("401")
        || text.contains("unauthorized")
        || text.contains("authentication required")
        || text.contains("auth required")
        || text.contains("oauth")
}

/// Resolves mustache templates in McpHttpServer headers and in the OAuth client
/// id and secret using Handlebars and provided environment variables
fn resolve_http_templates(
    mut http: McpHttpServer,
    env_vars: &BTreeMap<String, String>,
) -> anyhow::Result<McpHttpServer> {
    let handlebars = forge_app::TemplateEngine::handlebar_instance();

    // Create template data with env variables nested under "env"
    let template_data = serde_json::json!({"env": env_vars});

    let oauth_values = match &mut http.oauth {
        McpOAuthSetting::Configured(oauth) => vec![&mut oauth.client_id, &mut oauth.client_secret],
        McpOAuthSetting::AutoDetect | McpOAuthSetting::Disabled => vec![],
    };

    // Resolve templates in headers and OAuth client credentials
    for value in http
        .headers
        .values_mut()
        .chain(oauth_values.into_iter().flatten())
    {
        // Try to render the template, but keep original value if it fails
        if let Ok(resolved) = handlebars.render_template(value, &template_data) {
            *value = resolved;
        }
    }

    Ok(http)
}

fn build_header_map(
    headers: &BTreeMap<String, String>,
) -> std::collections::HashMap<HeaderName, HeaderValue> {
    headers
        .iter()
        .filter_map(|(k, v)| {
            let name = k.parse::<HeaderName>().ok()?;
            let val = v.parse::<HeaderValue>().ok()?;
            Some((name, val))
        })
        .collect()
}

/// Parameters an authorization server sends to the local OAuth callback.
#[derive(Debug, PartialEq)]
struct OAuthCallback {
    code: String,
    state: String,
    /// Issuer identifier (RFC 9207), which servers that advertise it require
    /// the client to check
    issuer: Option<String>,
}

impl OAuthCallback {
    /// Reads the callback parameters from the raw HTTP request.
    ///
    /// # Errors
    /// Returns an error if the server reported one, or if the code or the state
    /// is missing.
    fn from_request(request: &str) -> anyhow::Result<Self> {
        let first_line = request.lines().next().unwrap_or("");
        let path = first_line.split_whitespace().nth(1).unwrap_or("/");
        let query = path.split_once('?').map(|(_, query)| query).unwrap_or("");
        let mut params: std::collections::HashMap<String, String> =
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();

        let code = params.remove("code").ok_or_else(|| {
            let error = params.get("error").map(|e| e.as_str()).unwrap_or("unknown");
            let desc = params
                .get("error_description")
                .map(|d| d.as_str())
                .unwrap_or("No description");
            anyhow::anyhow!("OAuth error: {} - {}", error, desc)
        })?;
        let state = params
            .remove("state")
            .ok_or_else(|| anyhow::anyhow!("Missing state parameter in OAuth callback"))?;

        Ok(Self { code, state, issuer: params.remove("iss") })
    }
}

/// Creates an authorization manager that uses the configured endpoints instead
/// of the discovered ones. The servers may have private addresses, as those of
/// a company network do.
///
/// # Errors
/// Returns an error if the server URL is invalid, or if the server metadata is
/// needed and cannot be read.
async fn authorization_manager(
    server_url: &str,
    oauth: &McpOAuthConfig,
) -> anyhow::Result<AuthorizationManager> {
    let mut manager = AuthorizationManager::new_allowing_private_addresses(server_url)
        .await
        .context("Failed to create OAuth manager")?;

    let mut metadata = match manager.resolve_metadata().await {
        Ok(resolution) => resolution.metadata,
        // With both endpoints configured, discovery only adds details
        Err(_) if oauth.auth_url.is_some() && oauth.token_url.is_some() => {
            // Without the error, which can repeat parts of the configuration
            tracing::warn!("OAuth metadata discovery failed, using the configured endpoints");
            AuthorizationMetadata::default()
        }
        Err(e) => return Err(anyhow::Error::new(e).context("OAuth metadata discovery failed")),
    };
    if let Some(auth_url) = &oauth.auth_url {
        metadata.authorization_endpoint = auth_url.clone();
    }
    if let Some(token_url) = &oauth.token_url {
        metadata.token_endpoint = token_url.clone();
    }
    manager.set_metadata(metadata);

    Ok(manager)
}

/// Returns the stored access token for a server, refreshed if it has expired,
/// or `None` if there are no stored credentials.
///
/// # Errors
/// Returns an error if the credentials cannot be read or refreshed.
async fn stored_access_token(
    server_url: &str,
    oauth: &McpOAuthConfig,
    env: &Environment,
) -> anyhow::Result<Option<String>> {
    let storage = McpTokenStorage::new(server_url.to_string(), env.clone());
    if storage.load_credentials().await?.is_none() {
        return Ok(None);
    }

    let mut manager = authorization_manager(server_url, oauth).await?;
    manager.set_credential_store(storage);
    if !manager.initialize_from_store().await? {
        return Ok(None);
    }

    // The store keeps only the id of the client, and a confidential client also
    // needs its secret to refresh the token
    if let Some(client_id) = &oauth.client_id {
        let redirect_uri = oauth
            .redirect_uri
            .as_deref()
            .unwrap_or(DEFAULT_REDIRECT_URI);
        let mut client =
            OAuthClientConfig::new(client_id, redirect_uri).with_scopes(oauth.scopes.clone());
        if let Some(secret) = &oauth.client_secret {
            client = client.with_client_secret(secret);
        }
        manager.configure_client(client)?;
    }

    // In its own task, because a time limit must not stop a refresh: the server
    // may have replaced the old refresh token already
    let token = tokio::spawn(async move { manager.get_access_token().await }).await??;
    Ok(Some(token))
}

/// Returns the local address on which to wait for the OAuth callback.
///
/// # Errors
/// Returns an error if the redirect URI is not an `http` address of this
/// machine, because the callback could not be received there.
fn callback_addr(redirect_uri: &str) -> anyhow::Result<SocketAddr> {
    let url: url::Url = redirect_uri
        .parse()
        .map_err(|e| anyhow::anyhow!("Invalid OAuth redirect URI '{}': {}", redirect_uri, e))?;
    let ip = match url.host() {
        Some(url::Host::Domain("localhost")) => Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
        _ => None,
    };

    match (url.scheme(), ip, url.port_or_known_default()) {
        ("http", Some(ip), Some(port)) if ip.is_loopback() => Ok(SocketAddr::new(ip, port)),
        _ => Err(anyhow::anyhow!(
            "OAuth redirect URI '{}' must be an http address on localhost",
            redirect_uri
        )),
    }
}

/// Trigger OAuth authentication for a specific MCP server.
///
/// Runs the full OAuth flow: metadata discovery, dynamic registration unless
/// the server configuration names a client, browser-based authorization, and
/// token persistence.
///
/// # Arguments
/// * `http` - The MCP server to authenticate with, including its OAuth settings
/// * `env_vars` - Variables available to templates in the server configuration
/// * `env` - The environment for file system paths
/// * `ssh` - Whether to show how to forward the callback port over SSH
///
/// # Errors
/// Returns an error if the OAuth settings are unusable, or if any step of the
/// flow fails.
pub async fn mcp_auth(
    http: &McpHttpServer,
    env_vars: &BTreeMap<String, String>,
    env: &Environment,
    ssh: bool,
) -> anyhow::Result<()> {
    let http = resolve_http_templates(http.clone(), env_vars)?;
    let oauth = http.oauth_config().cloned().unwrap_or_default();

    let callback = callback_addr(
        oauth
            .redirect_uri
            .as_deref()
            .unwrap_or(DEFAULT_REDIRECT_URI),
    )?;

    authorize(&http.url, &oauth, env, |auth_url| {
        eprintln!("{}", login_instructions(auth_url, ssh.then_some(callback)));
        if let Err(e) = open::that(auth_url) {
            tracing::warn!("Failed to open browser: {}", e);
        }
    })
    .await
}

/// Returns the text shown while the login waits for the browser. It always has
/// the link, because over SSH a browser may open on the wrong computer without
/// an error.
///
/// # Arguments
/// * `tunnel` - The callback address to forward over SSH, if the user asked for
///   the command
fn login_instructions(auth_url: &str, tunnel: Option<SocketAddr>) -> String {
    let link = format!(
        "\nOpen this link in your browser to sign in, if it does not open by itself:\n{auth_url}\n"
    );
    match tunnel {
        Some(callback) => format!(
            "{link}\nBefore you open it, run this on the computer with the browser:\n\
             ssh -N -L {}:{callback} <user>@<host>\n",
            callback.port()
        ),
        None => link,
    }
}

/// Runs the OAuth flow and stores the resulting credentials.
///
/// # Arguments
/// * `open_browser` - Called with the authorization URL once the callback
///   server is listening
async fn authorize(
    server_url: &str,
    oauth: &McpOAuthConfig,
    env: &Environment,
    open_browser: impl FnOnce(&str),
) -> anyhow::Result<()> {
    for (name, value) in [
        ("clientId", &oauth.client_id),
        ("clientSecret", &oauth.client_secret),
    ] {
        if value.as_ref().is_some_and(|value| value.contains("{{")) {
            return Err(anyhow::anyhow!(
                "OAuth setting '{}' could not be resolved. Is its environment variable set?",
                name
            ));
        }
    }

    // Listen first, so that a busy port is reported before a client is
    // registered
    let redirect_uri = oauth
        .redirect_uri
        .as_deref()
        .unwrap_or(DEFAULT_REDIRECT_URI);
    let addr = callback_addr(redirect_uri)?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to start OAuth callback server on {}: {}", addr, e))?;

    let mut request = AuthorizationRequest::new(redirect_uri)
        .with_scopes(oauth.scopes.iter().map(|s| s.as_str()))
        .with_client_name("Wissetty");
    if let Some(client_id) = &oauth.client_id {
        request = request.with_preregistered_client(client_id);
    }
    if let Some(client_secret) = &oauth.client_secret {
        request = request.with_client_secret(client_secret);
    }

    let manager = authorization_manager(server_url, oauth).await?;
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, e)| anyhow::Error::new(e).context("OAuth authorization flow failed"))?;

    open_browser(session.get_authorization_url());

    let timeout = tokio::time::Duration::from_secs(300);
    let (mut stream, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| anyhow::anyhow!("OAuth callback timed out after 5 minutes"))?
        .map_err(|e| anyhow::anyhow!("Failed to accept OAuth callback: {}", e))?;

    // Read HTTP request and parse callback params
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 4096];
    let n = stream.read(&mut buf).await?;
    let request = buf.get(..n).unwrap_or(&[]).to_str_lossy();

    let result = finish_login(&session, &request, server_url, env).await;

    // Answer only now, so that the browser shows how the login ended
    let _ = stream
        .write_all(callback_response(result.is_ok()).as_bytes())
        .await;

    result
}

/// Exchanges the code of the callback for tokens and saves them.
///
/// # Arguments
/// * `request` - The raw HTTP request of the browser
///
/// # Errors
/// Returns an error if the callback reports one or is incomplete, if the
/// server refuses the code, or if the credentials cannot be saved.
async fn finish_login(
    session: &AuthorizationSession,
    request: &str,
    server_url: &str,
    env: &Environment,
) -> anyhow::Result<()> {
    let callback = OAuthCallback::from_request(request)?;

    session
        .handle_callback_with_issuer(&callback.code, &callback.state, callback.issuer.as_deref())
        .await
        .context("Failed to exchange authorization code")?;

    let credentials = session
        .get_credentials()
        .await
        .context("Failed to get credentials")?;

    let save_store = McpTokenStorage::new(server_url.to_string(), env.clone());
    let stored = StoredCredentials::new(credentials.0, credentials.1, vec![], None);
    save_store
        .save(stored)
        .await
        .context("Failed to save credentials")
}

/// Returns the HTTP response that tells the browser how the login ended. The
/// page has no details of an error, because they can contain text from the
/// server.
fn callback_response(success: bool) -> String {
    let (status, title, text, script) = if success {
        (
            "200 OK",
            "Authorization Successful",
            "You can close this window and return to Wissetty.",
            "<script>setTimeout(()=>window.close(),2000)</script>",
        )
    } else {
        (
            "400 Bad Request",
            "Authorization Failed",
            "Return to Wissetty to see the reason.",
            "",
        )
    };
    let body = format!(
        r#"<!doctype html><html><head><title>Wissetty - {title}</title></head><body style="font-family:-apple-system,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#111827;color:#f9fafb;"><div style="text-align:center;"><h1>{title}</h1><p style="color:#d1d5db;">{text}</p></div>{script}</body></html>"#
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Remove stored OAuth credentials for a specific MCP server.
///
/// # Arguments
/// * `server_url` - The URL of the MCP server to remove credentials for
/// * `env` - The environment for file system paths
pub async fn mcp_logout(server_url: &str, env: &Environment) -> anyhow::Result<()> {
    let storage = McpTokenStorage::new(server_url.to_string(), env.clone());
    storage.remove_credentials().await
}

/// Remove all stored MCP OAuth credentials.
///
/// # Arguments
/// * `env` - The environment for file system paths
pub async fn mcp_logout_all(env: &Environment) -> anyhow::Result<()> {
    crate::auth::McpCredentialStore::delete(env).await
}

/// Get the auth status for a specific MCP server.
///
/// Returns one of: "authenticated", "expired", "not_authenticated"
///
/// # Arguments
/// * `server_url` - The URL of the MCP server
/// * `env` - The environment for file system paths
pub async fn mcp_auth_status(server_url: &str, env: &Environment) -> String {
    let storage = McpTokenStorage::new(server_url.to_string(), env.clone());
    match storage.load_credentials().await {
        Ok(Some(entry)) => {
            if let Some(expires_at) = entry.tokens.expires_at {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                if expires_at <= now {
                    if entry.tokens.refresh_token.is_some() {
                        "expired (has refresh token)".to_string()
                    } else {
                        "expired".to_string()
                    }
                } else {
                    "authenticated".to_string()
                }
            } else {
                "authenticated".to_string()
            }
        }
        Ok(None) => "not authenticated".to_string(),
        Err(_) => "unknown (error reading credentials)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU16, Ordering};

    #[cfg(unix)]
    use forge_domain::McpStdioServer;
    use forge_domain::{Context, McpConfig, ToolCallId, ToolResult};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;
    use crate::auth::{
        McpClientRegistration, McpCredentialEntry, McpCredentialStore, McpOAuthTokens,
    };

    #[test]
    fn test_oauth_callback_with_issuer() {
        let fixture = "GET /callback?code=abc%2F1&state=xyz&iss=https%3A%2F%2Fauth.example.com HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";

        let actual = OAuthCallback::from_request(fixture).unwrap();

        let expected = OAuthCallback {
            code: "abc/1".to_string(),
            state: "xyz".to_string(),
            issuer: Some("https://auth.example.com".to_string()),
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_oauth_callback_without_issuer() {
        let fixture = "GET /callback?code=abc&state=xyz HTTP/1.1\r\n\r\n";

        let actual = OAuthCallback::from_request(fixture).unwrap();

        let expected = OAuthCallback {
            code: "abc".to_string(),
            state: "xyz".to_string(),
            issuer: None,
        };
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_oauth_callback_reports_server_error() {
        let fixture =
            "GET /callback?error=access_denied&error_description=No+access HTTP/1.1\r\n\r\n";

        let actual = OAuthCallback::from_request(fixture)
            .unwrap_err()
            .to_string();

        let expected = "OAuth error: access_denied - No access";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_resolve_http_templates_with_env() {
        let env_vars = BTreeMap::from([
            ("GH_TOKEN".to_string(), "secret_token_123".to_string()),
            ("API_KEY".to_string(), "api_key_456".to_string()),
        ]);

        let http = McpHttpServer {
            url: "https://api.example.com".to_string(),
            headers: BTreeMap::from([
                (
                    "Authorization".to_string(),
                    "Bearer {{env.GH_TOKEN}}".to_string(),
                ),
                ("X-API-Key".to_string(), "{{env.API_KEY}}".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
            ]),
            timeout: None,
            disable: false,
            oauth: Default::default(),
            protocol_version: Default::default(),
            connect_timeout: Default::default(),
        };

        let resolved = resolve_http_templates(http, &env_vars).unwrap();

        assert_eq!(
            resolved.headers.get("Authorization"),
            Some(&"Bearer secret_token_123".to_string())
        );
        assert_eq!(
            resolved.headers.get("X-API-Key"),
            Some(&"api_key_456".to_string())
        );
        assert_eq!(
            resolved.headers.get("Content-Type"),
            Some(&"application/json".to_string())
        );
    }

    #[test]
    fn test_resolve_http_templates_in_oauth_client() {
        let env_vars = BTreeMap::from([("SECRET".to_string(), "s3cret".to_string())]);
        let fixture = McpHttpServer {
            url: "https://api.example.com".to_string(),
            headers: BTreeMap::new(),
            timeout: None,
            disable: false,
            oauth: McpOAuthSetting::Configured(
                McpOAuthConfig::default()
                    .client_id("my-client")
                    .client_secret("{{env.SECRET}}"),
            ),
            protocol_version: Default::default(),
            connect_timeout: Default::default(),
        };

        let actual = resolve_http_templates(fixture, &env_vars).unwrap().oauth;

        let expected = McpOAuthSetting::Configured(
            McpOAuthConfig::default()
                .client_id("my-client")
                .client_secret("s3cret"),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_callback_addr() {
        let fixture = [
            DEFAULT_REDIRECT_URI,
            "http://localhost:9000/cb",
            "http://[::1]:9000/cb",
            "https://localhost:9000/cb",
            "http://example.com:9000/cb",
            "http://192.168.0.1:9000/cb",
        ];

        let actual = fixture.map(|uri| callback_addr(uri).ok().map(|addr| addr.to_string()));

        let expected = [
            Some("127.0.0.1:8765".to_string()),
            Some("127.0.0.1:9000".to_string()),
            Some("[::1]:9000".to_string()),
            None,
            None,
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_login_instructions_have_the_tunnel_only_on_request() {
        let fixture = callback_addr("http://localhost:9000/cb").unwrap();

        let actual = [None, Some(fixture)]
            .map(|tunnel| login_instructions("https://auth.example.com/authorize?a=1", tunnel));

        let expected = [
            "\nOpen this link in your browser to sign in, if it does not open by itself:\n\
             https://auth.example.com/authorize?a=1\n",
            "\nOpen this link in your browser to sign in, if it does not open by itself:\n\
             https://auth.example.com/authorize?a=1\n\n\
             Before you open it, run this on the computer with the browser:\n\
             ssh -N -L 9000:127.0.0.1:9000 <user>@<host>\n",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    fn env_fixture(dir: &TempDir) -> Environment {
        Environment {
            os: "test".to_string(),
            cwd: dir.path().to_path_buf(),
            home: Some(dir.path().to_path_buf()),
            shell: "bash".to_string(),
            base_path: dir.path().to_path_buf(),
        }
    }

    /// Returns a redirect URI with a port that is currently free. The port is
    /// below the range that the system uses for the connections of other tests.
    /// It is checked without a listener, because a process started by another
    /// test at that moment would inherit it and keep the port in use.
    async fn redirect_uri_fixture() -> String {
        static OFFSET: AtomicU16 = AtomicU16::new(0);
        let start = 20000 + (std::process::id() % 10000) as u16;
        loop {
            let port = start + OFFSET.fetch_add(1, Ordering::Relaxed);
            if TcpStream::connect(("127.0.0.1", port)).await.is_err() {
                return format!("http://127.0.0.1:{port}/cb");
            }
        }
    }

    /// Status line with extra headers, and the body of an HTTP response.
    type HttpAnswer = (String, String);

    fn json_answer(status: &str, body: Value) -> HttpAnswer {
        (
            format!("{status}\r\nContent-Type: application/json"),
            body.to_string(),
        )
    }

    /// Starts an HTTP server that records the requests it gets. `answer` gets
    /// the address of the server and the request.
    async fn http_server_fixture(
        answer: impl Fn(&str, &str) -> HttpAnswer + Send + 'static,
    ) -> anyhow::Result<(String, Arc<Mutex<Vec<String>>>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (url, log) = (base.clone(), requests.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = String::new();
                let mut buf = [0u8; 4096];
                // Headers and body may arrive separately, so read until the
                // announced length is there.
                loop {
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    request.push_str(&buf.get(..n).unwrap_or(&[]).to_str_lossy());
                    let complete = request.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        body.len() >= length
                    });
                    if n == 0 || complete {
                        break;
                    }
                }
                let (head, body) = answer(&url, &request);
                log.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        Ok((base, requests))
    }

    /// Answers like an OAuth server that accepts every client. Its metadata
    /// names `/authorize` and `/token`, and tokens are also issued at
    /// `/custom/token`.
    fn oauth_answer(url: &str, request: &str) -> HttpAnswer {
        match request.split_whitespace().nth(1).unwrap_or("") {
            "/.well-known/oauth-authorization-server" => json_answer(
                "200 OK",
                serde_json::json!({
                    "issuer": url,
                    "authorization_endpoint": format!("{url}/authorize"),
                    "token_endpoint": format!("{url}/token"),
                    "registration_endpoint": format!("{url}/register"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                }),
            ),
            "/register" => json_answer(
                "201 Created",
                serde_json::json!({
                    "client_id": "registered-client",
                    "redirect_uris": [],
                }),
            ),
            "/token" | "/custom/token" => json_answer(
                "200 OK",
                serde_json::json!({
                    "access_token": "new-access",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                }),
            ),
            _ => json_answer("404 Not Found", serde_json::json!({})),
        }
    }

    async fn oauth_server_fixture() -> anyhow::Result<(String, Arc<Mutex<Vec<String>>>)> {
        http_server_fixture(oauth_answer).await
    }

    /// Logs in with a browser that approves at once. Returns the path and the
    /// chosen query parameters of the authorization URL it was given.
    async fn login(
        url: &str,
        oauth: &McpOAuthConfig,
        env: &Environment,
    ) -> anyhow::Result<(String, Vec<Option<String>>)> {
        let mut opened = None;
        authorize(url, oauth, env, |auth_url| {
            let auth_url: url::Url = auth_url.parse().unwrap();
            let params: BTreeMap<String, String> = auth_url.query_pairs().into_owned().collect();
            let mut callback: url::Url = params.get("redirect_uri").unwrap().parse().unwrap();
            callback
                .query_pairs_mut()
                .append_pair("code", "the-code")
                .append_pair("state", params.get("state").unwrap());
            tokio::spawn(reqwest::get(callback));
            opened = Some((
                auth_url.path().to_string(),
                ["client_id", "redirect_uri", "scope"]
                    .map(|name| params.get(name).cloned())
                    .to_vec(),
            ));
        })
        .await?;
        opened.ok_or_else(|| anyhow::anyhow!("The browser was not opened"))
    }

    /// Returns the path and the Authorization header of every POST request.
    fn posts(requests: &Mutex<Vec<String>>) -> Vec<(String, Option<String>)> {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| {
                let path = request.strip_prefix("POST ")?.split_whitespace().next()?;
                let authorization = request
                    .lines()
                    .filter_map(|line| line.split_once(": "))
                    .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .map(|(_, value)| value.to_string());
                Some((path.to_string(), authorization))
            })
            .collect()
    }

    /// Saves the token `old-access` for the server.
    async fn save_token_fixture(
        url: &str,
        expires_at: Option<u64>,
        env: &Environment,
    ) -> anyhow::Result<()> {
        let entry = McpCredentialEntry {
            server_url: url.to_string(),
            tokens: McpOAuthTokens {
                access_token: "old-access".to_string(),
                refresh_token: Some("old-refresh".to_string()),
                expires_at,
                scope: None,
            },
            client_registration: Some(McpClientRegistration {
                client_id: "my-client".to_string(),
                client_secret: None,
                client_id_issued_at: None,
                client_secret_expires_at: None,
            }),
        };
        McpCredentialStore::update(env, |store| store.set(entry)).await?;
        Ok(())
    }

    /// `my-client:my-secret` as HTTP Basic credentials.
    const BASIC_CREDENTIALS: &str = "Basic bXktY2xpZW50Om15LXNlY3JldA==";

    #[tokio::test]
    async fn test_login_uses_oauth_settings() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, requests) = oauth_server_fixture().await.unwrap();
        let redirect_uri = redirect_uri_fixture().await;
        let fixture = McpOAuthConfig::default()
            .client_id("my-client")
            .client_secret("my-secret")
            .scopes(vec!["read".to_string(), "write".to_string()])
            .auth_url(format!("{url}/custom/authorize"))
            .token_url(format!("{url}/custom/token"))
            .redirect_uri(redirect_uri.clone());

        let opened = login(&url, &fixture, &env).await.unwrap();

        let token = stored_access_token(&url, &fixture, &env).await.unwrap();
        let actual = (opened, posts(&requests), token);
        let expected = (
            (
                "/custom/authorize".to_string(),
                vec![
                    Some("my-client".to_string()),
                    Some(redirect_uri),
                    Some("read write".to_string()),
                ],
            ),
            vec![(
                "/custom/token".to_string(),
                Some(BASIC_CREDENTIALS.to_string()),
            )],
            Some("new-access".to_string()),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_login_registers_client_without_client_id() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, requests) = oauth_server_fixture().await.unwrap();
        let redirect_uri = redirect_uri_fixture().await;
        let fixture = McpOAuthConfig::default().redirect_uri(redirect_uri.clone());

        let opened = login(&url, &fixture, &env).await.unwrap();

        let actual = (opened, posts(&requests));
        let expected = (
            (
                "/authorize".to_string(),
                vec![
                    Some("registered-client".to_string()),
                    Some(redirect_uri),
                    None,
                ],
            ),
            vec![
                ("/register".to_string(), None),
                ("/token".to_string(), None),
            ],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_login_rejects_unresolved_secret() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let fixture = McpOAuthConfig::default()
            .client_id("my-client")
            .client_secret("{{env.MISSING}}");

        let actual = login("https://example.com/mcp", &fixture, &env)
            .await
            .unwrap_err()
            .to_string();

        let expected = "OAuth setting 'clientSecret' could not be resolved. \
             Is its environment variable set?";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_refresh_sends_client_secret() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, requests) = oauth_server_fixture().await.unwrap();
        save_token_fixture(&url, Some(1), &env).await.unwrap();
        let fixture = McpOAuthConfig::default()
            .client_id("my-client")
            .client_secret("my-secret");

        let token = stored_access_token(&url, &fixture, &env).await.unwrap();

        let actual = (token, posts(&requests));
        let expected = (
            Some("new-access".to_string()),
            vec![("/token".to_string(), Some(BASIC_CREDENTIALS.to_string()))],
        );
        assert_eq!(actual, expected);
    }

    /// Set in the copy of the test program that uses the proxy
    const BEHIND_PROXY: &str = "WISSETTY_TEST_BEHIND_PROXY";

    /// Answers like the proxy of a company network with an MCP server that
    /// needs the token `new-access` and an authorization server that has a
    /// private address.
    fn private_network_answer(_: &str, request: &str) -> HttpAnswer {
        let target = request.split_whitespace().nth(1).unwrap_or("");
        if let Some(path) = target.strip_prefix("http://10.0.0.9") {
            return oauth_answer("http://10.0.0.9", &format!("GET {path} HTTP/1.1"));
        }
        match target {
            "http://mcp.corp.test/" if request.contains("Bearer new-access") => {
                mcp_answer(request, mcp_reply)
            }
            "http://mcp.corp.test/" => (
                "401 Unauthorized\r\nWWW-Authenticate: Bearer".to_string(),
                String::new(),
            ),
            "http://mcp.corp.test/.well-known/oauth-protected-resource" => json_answer(
                "200 OK",
                serde_json::json!({
                    "resource": "http://mcp.corp.test/",
                    "authorization_servers": ["http://10.0.0.9"],
                }),
            ),
            _ => json_answer("404 Not Found", serde_json::json!({})),
        }
    }

    /// The proxy makes the test independent of the network. Its address is a
    /// variable of the whole process, so the test runs itself again with it.
    #[tokio::test]
    async fn test_login_and_refresh_with_a_private_address() {
        if std::env::var_os(BEHIND_PROXY).is_none() {
            let (proxy, _) = http_server_fixture(private_network_answer).await.unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            for name in ["all_proxy", "https_proxy"] {
                command.env_remove(name).env_remove(name.to_uppercase());
            }
            let output = command
                .args([
                    "--exact",
                    "mcp_client::tests::test_login_and_refresh_with_a_private_address",
                ])
                .env(BEHIND_PROXY, "1")
                .env("http_proxy", &proxy)
                .env("HTTP_PROXY", &proxy)
                .env("no_proxy", "127.0.0.1")
                .env("NO_PROXY", "127.0.0.1")
                .output()
                .await
                .unwrap();

            let actual = output.stdout.to_str_lossy();
            assert!(
                output.status.success() && actual.contains("1 passed"),
                "{actual}"
            );
            return;
        }

        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let url = "http://mcp.corp.test/";
        let fixture = McpOAuthConfig::default().redirect_uri(redirect_uri_fixture().await);

        login(url, &fixture, &env).await.unwrap();
        let after_login = use_server(http_config(url, None), &env).await.unwrap();
        save_token_fixture(url, Some(1), &env).await.unwrap();
        let after_refresh = use_server(http_config(url, None), &env).await.unwrap();

        let actual = (after_login, after_refresh);
        let expected = (greeting(), greeting());
        assert_eq!(actual, expected);
    }

    /// Runs a login in which the browser returns with `query`. Returns whether
    /// the login worked, and the status and heading of the page in the browser.
    async fn login_page_fixture(
        query: &str,
        token_answer: HttpAnswer,
        env: &Environment,
    ) -> anyhow::Result<(bool, u16, String)> {
        let (url, _) = http_server_fixture(move |url, request| {
            if request.starts_with("POST /token") {
                token_answer.clone()
            } else {
                oauth_answer(url, request)
            }
        })
        .await?;
        let oauth = McpOAuthConfig::default().redirect_uri(redirect_uri_fixture().await);

        let mut browser = None;
        let result = authorize(&url, &oauth, env, |auth_url| {
            let auth_url: url::Url = auth_url.parse().unwrap();
            let params: BTreeMap<String, String> = auth_url.query_pairs().into_owned().collect();
            let mut callback: url::Url = params.get("redirect_uri").unwrap().parse().unwrap();
            callback.set_query(Some(query));
            callback
                .query_pairs_mut()
                .append_pair("state", params.get("state").unwrap());
            browser = Some(tokio::spawn(reqwest::get(callback)));
        })
        .await;

        let response = browser.context("The browser was not opened")?.await??;
        let status = response.status().as_u16();
        let page = response.text().await?;
        let heading = page
            .split_once("<h1>")
            .and_then(|(_, rest)| rest.split_once("</h1>"))
            .map(|(heading, _)| heading.to_string())
            .context("The page has no heading")?;
        Ok((result.is_ok(), status, heading))
    }

    #[tokio::test]
    async fn test_browser_shows_how_the_login_ended() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        // A directory in place of the file makes saving fail
        let broken = TempDir::new().unwrap();
        std::fs::create_dir(broken.path().join(".mcp-credentials.json")).unwrap();
        let token = || oauth_answer("", "POST /token HTTP/1.1");
        let refused = json_answer(
            "400 Bad Request",
            serde_json::json!({"error": "invalid_grant"}),
        );

        let actual = [
            login_page_fixture("code=x", token(), &env).await.unwrap(),
            login_page_fixture("code=x", refused, &env).await.unwrap(),
            login_page_fixture("error=access_denied", token(), &env)
                .await
                .unwrap(),
            login_page_fixture("code=x", token(), &env_fixture(&broken))
                .await
                .unwrap(),
        ];

        let failed = (false, 400, "Authorization Failed".to_string());
        let expected = [
            (true, 200, "Authorization Successful".to_string()),
            failed.clone(),
            failed.clone(),
            failed,
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_failed_login_names_the_cause() {
        let dir = TempDir::new().unwrap();
        // Nothing listens at a free port
        let url = redirect_uri_fixture().await;
        let fixture = McpOAuthConfig::default().redirect_uri(redirect_uri_fixture().await);

        let error = login(&url, &fixture, &env_fixture(&dir)).await.unwrap_err();

        let actual = error
            .chain()
            .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
            .any(|cause| cause.kind() == std::io::ErrorKind::ConnectionRefused);
        assert!(actual, "{error:#}");
    }

    #[tokio::test]
    async fn test_failed_refresh_asks_for_a_login_only_when_it_is_needed() {
        let fixture = [
            ("503 Service Unavailable", "temporarily_unavailable"),
            ("400 Bad Request", "invalid_grant"),
        ];

        let mut actual = Vec::new();
        for (status, code) in fixture {
            let dir = TempDir::new().unwrap();
            let env = env_fixture(&dir);
            let (url, _) = http_server_fixture(move |url, request| {
                if request.starts_with("POST /token ") {
                    json_answer(status, serde_json::json!({"error": code}))
                } else {
                    protected_mcp_answer(url, &request.replace("old-access", ""))
                }
            })
            .await
            .unwrap();
            save_token_fixture(&url, Some(1), &env).await.unwrap();

            let result = use_server(http_config(&url, None), &env).await;

            let error = format!("{:#}", result.unwrap_err());
            actual.push((
                error.contains("requires authentication"),
                error.contains("OAuth token refresh failed"),
            ));
        }

        let expected = vec![(false, true), (true, false)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_resolve_http_templates_missing_env_var() {
        let env_vars = BTreeMap::new(); // Empty env vars

        let http = McpHttpServer {
            url: "https://api.example.com".to_string(),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                "Bearer {{env.MISSING_VAR}}".to_string(),
            )]),
            timeout: None,
            disable: false,
            oauth: Default::default(),
            protocol_version: Default::default(),
            connect_timeout: Default::default(),
        };

        let resolved = resolve_http_templates(http, &env_vars).unwrap();

        // Should keep original value if template rendering fails
        assert_eq!(
            resolved.headers.get("Authorization"),
            Some(&"Bearer {{env.MISSING_VAR}}".to_string())
        );
    }

    #[test]
    fn test_resolve_http_templates_preserves_url_and_disable() {
        let env_vars = BTreeMap::from([("TOKEN".to_string(), "test".to_string())]);

        let http = McpHttpServer {
            url: "https://test.example.com".to_string(),
            headers: BTreeMap::from([("Auth".to_string(), "{{env.TOKEN}}".to_string())]),
            timeout: None,
            disable: true,
            oauth: Default::default(),
            protocol_version: Default::default(),
            connect_timeout: Default::default(),
        };

        let resolved = resolve_http_templates(http, &env_vars).unwrap();

        assert_eq!(resolved.url, "https://test.example.com");
        assert_eq!(resolved.disable, true);
        assert_eq!(resolved.headers.get("Auth"), Some(&"test".to_string()));
    }

    /// Result or error with which an MCP server with one tool answers `method`.
    /// It accepts every version in `initialize`.
    fn mcp_reply(method: &str, version: &str) -> Value {
        match method {
            "initialize" => serde_json::json!({"result": {
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "test", "version": "1"},
            }}),
            "server/discover" => serde_json::json!({"result": {
                "resultType": "complete",
                "supportedVersions": ["2026-07-28"],
                "capabilities": {"tools": {}},
                "ttlMs": 0,
                "cacheScope": "private",
            }}),
            "tools/list" => serde_json::json!({"result": {
                "resultType": "complete",
                "tools": [{"name": "greet", "inputSchema": {"type": "object"}}],
                "ttlMs": 0,
                "cacheScope": "private",
            }}),
            "tools/call" => serde_json::json!({"result": {
                "resultType": "complete",
                "content": [{"type": "text", "text": "hello"}],
            }}),
            _ => rpc_error(-32601, "Method not found"),
        }
    }

    fn rpc_error(code: i32, message: &str) -> Value {
        serde_json::json!({"error": {"code": code, "message": message}})
    }

    /// Returns the JSON-RPC message in an HTTP request, if there is one.
    fn message(request: &str) -> Option<Value> {
        serde_json::from_str(request.split_once("\r\n\r\n")?.1).ok()
    }

    fn requested_version(message: &Value) -> Option<String> {
        let params = message.get("params")?;
        params
            .get("protocolVersion")
            .or_else(|| {
                params
                    .get("_meta")?
                    .get("io.modelcontextprotocol/protocolVersion")
            })?
            .as_str()
            .map(str::to_string)
    }

    /// Answers like an MCP server over HTTP that replies with `reply`.
    fn mcp_answer(request: &str, reply: impl Fn(&str, &str) -> Value) -> HttpAnswer {
        let Some(message) = message(request) else {
            return json_answer("405 Method Not Allowed", serde_json::json!({}));
        };
        let Some(id) = message.get("id") else {
            return ("202 Accepted".to_string(), String::new());
        };
        let method = message.get("method").and_then(Value::as_str).unwrap();
        let version = requested_version(&message).unwrap_or_default();
        let mut body = reply(method, &version);
        body["jsonrpc"] = "2.0".into();
        body["id"] = id.clone();
        json_answer("200 OK", body)
    }

    /// Answers like an MCP server that needs the token `old-access`.
    fn protected_mcp_answer(url: &str, request: &str) -> HttpAnswer {
        if request.contains("Bearer old-access") {
            mcp_answer(request, mcp_reply)
        } else if request.starts_with("POST / ") {
            (
                "401 Unauthorized\r\nWWW-Authenticate: Bearer".to_string(),
                String::new(),
            )
        } else {
            oauth_answer(url, request)
        }
    }

    /// Method and protocol version of every message.
    type Session = Vec<(String, Option<String>)>;

    /// Returns the method and the version of every recorded MCP message.
    fn sent(messages: impl IntoIterator<Item = Value>) -> Session {
        messages
            .into_iter()
            .map(|message| {
                (
                    message["method"].as_str().unwrap().to_string(),
                    requested_version(&message),
                )
            })
            .collect()
    }

    fn sent_http(requests: &Mutex<Vec<String>>) -> Session {
        sent(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter_map(|request| message(request)),
        )
    }

    fn http_config(url: &str, version: Option<&str>) -> McpServerConfig {
        let server = McpHttpServer::default().url(url);
        McpServerConfig::Http(match version {
            Some(version) => server.protocol_version(Value::from(version)),
            None => server,
        })
    }

    /// Lists the tools and calls the first one, within a time limit. Returns
    /// the name of the tool and its answer.
    async fn use_server(
        config: McpServerConfig,
        env: &Environment,
    ) -> anyhow::Result<(String, ToolOutput)> {
        let fixture = ForgeMcpClient::new(config, &BTreeMap::new(), env.clone());
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            let tools = McpClientInfra::list(&fixture).await?;
            let name = tools.first().expect("One tool").name.clone();
            let output =
                McpClientInfra::call(&fixture, &name, Value::Object(Default::default())).await?;
            Ok((name.to_string(), output))
        })
        .await?
    }

    fn greeting() -> (String, ToolOutput) {
        (
            "greet".to_string(),
            ToolOutput::from(vec![ToolOutput::text("hello")].into_iter()).is_error(false),
        )
    }

    /// Messages of a session with a handshake in which one tool is listed and
    /// called.
    fn initialize_session(version: &str) -> Session {
        vec![
            ("initialize".to_string(), Some(version.to_string())),
            ("notifications/initialized".to_string(), None),
            ("tools/list".to_string(), None),
            ("tools/call".to_string(), None),
        ]
    }

    /// The same for the version without a handshake.
    fn discover_session() -> Session {
        ["server/discover", "tools/list", "tools/call"]
            .map(|method| (method.to_string(), Some("2026-07-28".to_string())))
            .to_vec()
    }

    /// Setting and the session it must lead to, for every version.
    fn sessions() -> Vec<(Option<&'static str>, Session)> {
        vec![
            (None, initialize_session("2025-11-25")),
            (Some("2024-11-05"), initialize_session("2024-11-05")),
            (Some("2025-03-26"), initialize_session("2025-03-26")),
            (Some("2025-06-18"), initialize_session("2025-06-18")),
            (Some("2025-11-25"), initialize_session("2025-11-25")),
            (Some("2026-07-28"), discover_session()),
        ]
    }

    const HINT: &str = "set 'protocolVersion' for it in .mcp.json to one of: \
         2024-11-05, 2025-03-26, 2025-06-18, 2025-11-25, 2026-07-28";

    /// A local MCP server that writes its input to `$LOG` and answers with the
    /// replies in the environment.
    #[cfg(unix)]
    const STDIO_SERVER: &str = r#"
        while IFS= read -r line; do
            printf '%s\n' "$line" >> "$LOG"
            case "$line" in
                *'"method":"initialize"'*) reply=$INITIALIZE ;;
                *'"method":"server/discover"'*) reply=$DISCOVER ;;
                *'"method":"tools/list"'*) reply=$LIST ;;
                *'"method":"tools/call"'*) reply=$CALL ;;
                *) continue ;;
            esac
            id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
            printf '{"jsonrpc":"2.0","id":%s,%s\n' "$id" "${reply#?}"
        done
    "#;

    /// Returns the variables with the replies of the local server.
    #[cfg(unix)]
    fn stdio_replies(
        version: &str,
        reply: impl Fn(&str, &str) -> Value,
    ) -> BTreeMap<String, String> {
        [
            ("INITIALIZE", "initialize"),
            ("DISCOVER", "server/discover"),
            ("LIST", "tools/list"),
            ("CALL", "tools/call"),
        ]
        .map(|(name, method)| (name.to_string(), reply(method, version).to_string()))
        .into()
    }

    /// Uses a local server and returns the result with the messages it got.
    #[cfg(unix)]
    async fn use_stdio_server(
        version: Option<&str>,
        reply: impl Fn(&str, &str) -> Value,
    ) -> (anyhow::Result<(String, ToolOutput)>, Session) {
        let dir = TempDir::new().unwrap();
        let log = dir.path().join("log");
        let mut env = stdio_replies(version.unwrap_or("2025-11-25"), reply);
        env.insert("LOG".to_string(), log.display().to_string());
        let mut server = McpStdioServer::default()
            .command("sh")
            .args(vec!["-c".to_string(), STDIO_SERVER.to_string()])
            .env(env);
        if let Some(version) = version {
            server = server.protocol_version(Value::from(version));
        }

        let result = use_server(McpServerConfig::Stdio(server), &env_fixture(&dir)).await;

        let log = std::fs::read_to_string(log).unwrap();
        let messages = log.lines().map(|line| serde_json::from_str(line).unwrap());
        (result, sent(messages))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_stdio_server_runs_in_the_directory_of_the_session() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("server.sh"), STDIO_SERVER).unwrap();
        let mut env = stdio_replies("2025-11-25", mcp_reply);
        env.insert("LOG".to_string(), "log".to_string());
        let fixture = McpStdioServer::default()
            .command("sh")
            .args(vec!["server.sh".to_string()])
            .env(env);

        let actual = use_server(McpServerConfig::Stdio(fixture), &env_fixture(&dir)).await;

        let expected = greeting();
        assert_eq!(actual.unwrap(), expected);
        assert!(dir.path().join("log").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_protocol_version_over_stdio() {
        for (version, session) in sessions() {
            let (result, messages) = use_stdio_server(version, mcp_reply).await;

            let actual = (result.unwrap(), messages);
            let expected = (greeting(), session);
            assert_eq!(actual, expected);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_rejected_handshake_over_stdio() {
        for (version, method) in [
            (None, "initialize"),
            (Some("2024-11-05"), "initialize"),
            (Some("2026-07-28"), "server/discover"),
        ] {
            let (result, messages) =
                use_stdio_server(version, |_, _| rpc_error(-32601, "Method not found")).await;

            let version = version.unwrap_or("2025-11-25");
            let error = format!("{:#}", result.unwrap_err());
            let actual = (
                error.contains(&format!("protocol version {version} failed")),
                error.contains(HINT),
                error.contains("Method not found"),
                messages,
            );
            let expected = (
                true,
                true,
                true,
                vec![(method.to_string(), Some(version.to_string()))],
            );
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_protocol_version_over_http() {
        let dir = TempDir::new().unwrap();
        for (version, session) in sessions() {
            let (url, requests) = http_server_fixture(|_, request| mcp_answer(request, mcp_reply))
                .await
                .unwrap();

            let result = use_server(http_config(&url, version), &env_fixture(&dir)).await;

            let actual = (result.unwrap(), sent_http(&requests));
            let expected = (greeting(), session);
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_protocol_version_with_stored_token() {
        for (version, session) in sessions() {
            let dir = TempDir::new().unwrap();
            let env = env_fixture(&dir);
            let (url, requests) = http_server_fixture(protected_mcp_answer).await.unwrap();
            save_token_fixture(&url, None, &env).await.unwrap();

            let result = use_server(http_config(&url, version), &env).await;

            let actual = (result.unwrap(), sent_http(&requests));
            // The first request is sent without the token and refused
            let mut messages = vec![session.first().unwrap().clone()];
            messages.extend(session);
            let expected = (greeting(), messages);
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_server_may_choose_another_older_version() {
        let dir = TempDir::new().unwrap();
        let (url, requests) = http_server_fixture(|_, request| {
            mcp_answer(request, |method, _| mcp_reply(method, "2024-11-05"))
        })
        .await
        .unwrap();

        let result = use_server(http_config(&url, None), &env_fixture(&dir)).await;

        let actual = (result.unwrap(), sent_http(&requests));
        let expected = (greeting(), initialize_session("2025-11-25"));
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_protocol_version_fails_only_its_server() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (invalid_url, invalid_requests) =
            http_server_fixture(|_, request| mcp_answer(request, mcp_reply))
                .await
                .unwrap();
        let (valid_url, _) = http_server_fixture(|_, request| mcp_answer(request, mcp_reply))
            .await
            .unwrap();
        let fixture: McpConfig = serde_json::from_value(serde_json::json!({"mcpServers": {
            "a": {"command": "/does/not/exist", "protocolVersion": "latest"},
            "b": {"url": invalid_url, "protocolVersion": null},
            "c": {"url": valid_url},
        }}))
        .unwrap();

        let mut actual = Vec::new();
        for config in fixture.mcp_servers.into_values() {
            let result = use_server(config, &env).await;
            actual.push(result.map_err(|error| format!("{error:#}")));
        }

        let allowed = "Allowed values: 2024-11-05, 2025-03-26, 2025-06-18, 2025-11-25, 2026-07-28";
        let expected = vec![
            Err(format!("Invalid protocolVersion \"latest\". {allowed}")),
            Err(format!("Invalid protocolVersion null. {allowed}")),
            Ok(greeting()),
        ];
        assert_eq!(actual, expected);
        assert!(invalid_requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_rejected_handshake_over_http() {
        let not_found =
            |request: &str| mcp_answer(request, |_, _| rpc_error(-32601, "Method not found"));
        let bad_request = |_: &str| {
            (
                "400 Bad Request\r\nContent-Type: text/plain".to_string(),
                "Unknown version".to_string(),
            )
        };
        // Has a word in its text that otherwise means a missing login
        let unsupported =
            |request: &str| mcp_answer(request, |_, _| rpc_error(-32022, "unauthorized version"));
        type Answer = fn(&str) -> HttpAnswer;
        let fixture: [(Option<&str>, Answer, &str); 5] = [
            (None, not_found, "Method not found"),
            (Some("2026-07-28"), not_found, "Method not found"),
            (None, bad_request, "Unknown version"),
            (None, unsupported, "unauthorized version"),
            (
                Some("2026-07-28"),
                unsupported,
                "no compatible protocol version",
            ),
        ];

        for (version, answer, cause) in fixture {
            let dir = TempDir::new().unwrap();
            let (url, requests) = http_server_fixture(move |_, request| answer(request))
                .await
                .unwrap();

            let result = use_server(http_config(&url, version), &env_fixture(&dir)).await;

            let error = format!("{:#}", result.unwrap_err());
            let mut methods: Vec<_> = sent_http(&requests)
                .into_iter()
                .map(|(method, _)| method)
                .collect();
            // rmcp may repeat the discovery once
            methods.dedup();
            let actual = (
                error.contains(HINT),
                error.contains(cause),
                error.contains("mcp login"),
                methods,
            );
            let method = version.map_or("initialize", |_| "server/discover");
            let expected = (true, true, false, vec![method.to_string()]);
            assert_eq!(actual, expected, "{error}");
        }
    }

    #[tokio::test]
    async fn test_missing_login_has_no_version_hint() {
        for header in ["", "\r\nWWW-Authenticate: Bearer"] {
            let dir = TempDir::new().unwrap();
            let (url, _) = http_server_fixture(move |_, _| {
                (format!("401 Unauthorized{header}"), String::new())
            })
            .await
            .unwrap();

            let result = use_server(http_config(&url, None), &env_fixture(&dir)).await;

            let actual = format!("{:#}", result.unwrap_err());
            let expected = "This MCP server requires authentication. \
                 Run 'mcp login <name>' to authenticate.";
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_refused_token_has_no_version_hint() {
        for header in ["", "\r\nWWW-Authenticate: Bearer"] {
            let dir = TempDir::new().unwrap();
            let env = env_fixture(&dir);
            let (url, requests) = http_server_fixture(move |url, request| {
                if request.starts_with("POST / ") {
                    (format!("401 Unauthorized{header}"), String::new())
                } else {
                    oauth_answer(url, request)
                }
            })
            .await
            .unwrap();
            save_token_fixture(&url, None, &env).await.unwrap();

            let result = use_server(http_config(&url, None), &env).await;

            let error = format!("{:#}", result.unwrap_err());
            let actual = (error.contains("protocolVersion"), posts(&requests));
            let expected = (
                false,
                vec![
                    ("/".to_string(), None),
                    ("/".to_string(), Some("Bearer old-access".to_string())),
                ],
            );
            assert_eq!(actual, expected, "{error}");
        }
    }

    /// Answers `tools/list` with pages of one tool: `first`, `second`, and so
    /// on up to the number of pages.
    fn paged_answer(request: &str, pages: usize) -> HttpAnswer {
        let page = message(request)
            .and_then(|message| message["params"]["cursor"].as_str()?.parse().ok())
            .unwrap_or(1);
        mcp_answer(request, |method, version| {
            let mut reply = mcp_reply(method, version);
            if method == "tools/list" {
                reply["result"]["tools"][0]["name"] = format!("tool_{page}").into();
                if page < pages {
                    reply["result"]["nextCursor"] = (page + 1).to_string().into();
                }
            }
            reply
        })
    }

    #[tokio::test]
    async fn test_list_reads_all_pages_up_to_a_limit() {
        let fixture = [3, usize::MAX];

        let mut actual = Vec::new();
        for pages in fixture {
            let dir = TempDir::new().unwrap();
            let (url, _) = http_server_fixture(move |_, request| paged_answer(request, pages))
                .await
                .unwrap();
            let client =
                ForgeMcpClient::new(http_config(&url, None), &BTreeMap::new(), env_fixture(&dir));
            let tools = McpClientInfra::list(&client).await.ok();
            actual.push(tools.map(|tools| {
                tools
                    .iter()
                    .map(|tool| tool.name.to_string())
                    .collect::<Vec<_>>()
            }));
        }

        let expected = vec![
            Some(["tool_1", "tool_2", "tool_3"].map(str::to_string).to_vec()),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_connect_timeout_stops_waiting_for_a_silent_server() {
        let dir = TempDir::new().unwrap();
        // Accepts connections but never answers
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let config = McpServerConfig::Http(McpHttpServer::default().url(url).connect_timeout(1u64));
        let fixture = ForgeMcpClient::new(config, &BTreeMap::new(), env_fixture(&dir));

        let list = McpClientInfra::list(&fixture).await.unwrap_err();
        let call = McpClientInfra::call(&fixture, &ToolName::new("greet"), serde_json::json!({}))
            .await
            .unwrap_err();

        let actual = [list, call].map(|error| error.to_string());
        let expected =
            ["Connecting to the MCP server took longer than 1 seconds. To allow more time, \
             set 'connectTimeout' for it in .mcp.json."; 2]
                .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_connect_timeout_does_not_stop_a_token_refresh() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, _) = http_server_fixture(|url, request| {
            if request.starts_with("POST /token ") {
                std::thread::sleep(std::time::Duration::from_millis(1500));
            }
            protected_mcp_answer(url, request)
        })
        .await
        .unwrap();
        save_token_fixture(&url, Some(1), &env).await.unwrap();
        let config = McpServerConfig::Http(
            McpHttpServer::default()
                .url(url.clone())
                .connect_timeout(1u64),
        );
        let fixture = ForgeMcpClient::new(config, &BTreeMap::new(), env.clone());

        let error = McpClientInfra::list(&fixture).await.unwrap_err();

        let saved = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let store = McpCredentialStore::load(&env).await.unwrap();
                let token = store.get(&url).unwrap().tokens.access_token.clone();
                if token != "old-access" {
                    break token;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let actual = (error.to_string().contains("connectTimeout"), saved);
        let expected = (true, "new-access".to_string());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_custom_headers_are_sent_with_a_token() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, requests) = http_server_fixture(protected_mcp_answer).await.unwrap();
        save_token_fixture(&url, None, &env).await.unwrap();
        let headers = [
            ("X-Tenant", "blue"),
            ("AUTHORIZATION", "Basic wrong"),
            ("Accept", "text/plain"),
            ("Mcp-Session-Id", "wrong"),
            ("Last-Event-Id", "wrong"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()));
        let fixture = McpHttpServer::default()
            .url(url)
            .headers(BTreeMap::from(headers))
            .oauth(McpOAuthSetting::Configured(McpOAuthConfig::default()));

        let output = use_server(McpServerConfig::Http(fixture), &env)
            .await
            .unwrap();

        let requests = requests.lock().unwrap();
        let call = requests
            .iter()
            .find(|request| request.contains("tools/call"))
            .unwrap();
        let mut sent: Vec<_> = call
            .lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
            .filter(|(name, value)| {
                ["x-tenant", "authorization"].contains(&name.as_str())
                    || ["text/plain", "wrong"].contains(&value.as_str())
            })
            .collect();
        sent.sort();
        let actual = (output, sent);
        let expected = (
            greeting(),
            vec![
                ("authorization".to_string(), "Bearer old-access".to_string()),
                ("x-tenant".to_string(), "blue".to_string()),
            ],
        );
        assert_eq!(actual, expected);
    }

    /// Collects the log lines of the current thread.
    #[derive(Clone, Default)]
    struct LogFixture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogFixture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl LogFixture {
        fn start(&self) -> tracing::subscriber::DefaultGuard {
            let log = self.clone();
            tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::TRACE)
                    .with_ansi(false)
                    .with_writer(move || log.clone())
                    .finish(),
            )
        }

        /// Returns the lines that the log of the application keeps.
        fn text(&self) -> String {
            let log = self.0.lock().unwrap();
            log.to_str_lossy()
                .lines()
                .filter(|line| line.contains(" forge_"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_server_cannot_repeat_its_secret() {
        let log = LogFixture::default();
        let _guard = log.start();
        let error = |_: &str| rpc_error(-32000, "wrong top-secret");
        let error_result = |_: &str| {
            serde_json::json!({"result": {
                "content": [{"type": "text", "text": "wrong top-secret"}],
                "isError": true
            }})
        };
        type Reply = fn(&str) -> Value;
        let fixture: [Reply; 2] = [error, error_result];

        let mut actual = Vec::new();
        for reply in fixture {
            let dir = TempDir::new().unwrap();
            let mut env = stdio_replies("2025-11-25", |method, version| match method {
                "tools/call" => reply(method),
                _ => mcp_reply(method, version),
            });
            env.insert(
                "LOG".to_string(),
                dir.path().join("log").display().to_string(),
            );
            env.insert("KEY".to_string(), "top-secret".to_string());
            let script = format!("echo \"started with $KEY\" >&2\n{STDIO_SERVER}");
            let server = McpStdioServer::default()
                .command("sh")
                .args(vec!["-c".to_string(), script])
                .env(env);
            let result = use_server(McpServerConfig::Stdio(server), &env_fixture(&dir)).await;
            actual.push(match result {
                Ok((_, output)) => output.as_str().unwrap().to_string(),
                Err(error) => format!("{error:#}"),
            });
        }

        let expected = vec![
            "Mcp error: -32000: wrong [hidden]".to_string(),
            "wrong [hidden]".to_string(),
        ];
        assert_eq!(actual, expected);
        let log = log.text();
        assert!(log.contains("MCP server stderr: started with [hidden]"));
        assert!(!log.contains("top-secret"));
    }

    #[tokio::test]
    async fn test_token_stays_hidden_after_a_logout() {
        let dir = TempDir::new().unwrap();
        let env = env_fixture(&dir);
        let (url, _) = http_server_fixture(|url, request| {
            if request.contains("Bearer old-access") && request.contains("tools/call") {
                mcp_answer(request, |_, _| rpc_error(-32000, "wrong old-access"))
            } else {
                protected_mcp_answer(url, request)
            }
        })
        .await
        .unwrap();
        save_token_fixture(&url, None, &env).await.unwrap();
        let fixture = ForgeMcpClient::new(http_config(&url, None), &BTreeMap::new(), env.clone());
        McpClientInfra::list(&fixture).await.unwrap();
        mcp_logout(&url, &env).await.unwrap();

        let input = Value::Object(Default::default());
        let actual = McpClientInfra::call(&fixture, &ToolName::new("greet"), input)
            .await
            .unwrap_err();

        let expected = "Mcp error: -32000: wrong [hidden]";
        assert_eq!(format!("{actual:#}"), expected);
    }

    #[tokio::test]
    async fn test_failed_refresh_does_not_show_the_tokens() {
        let log = LogFixture::default();
        let guard = log.start();
        let mut actual = Vec::new();
        for (status, code) in [
            ("500 Internal Server Error", "server_error"),
            ("400 Bad Request", "invalid_grant"),
        ] {
            let dir = TempDir::new().unwrap();
            let env = env_fixture(&dir);
            let (url, _) = http_server_fixture(move |url, request| {
                if request.starts_with("POST /token ") {
                    let description = "old-refresh of old-access is wrong";
                    json_answer(
                        status,
                        serde_json::json!({"error": code, "error_description": description}),
                    )
                } else {
                    protected_mcp_answer(url, &request.replace("old-access", ""))
                }
            })
            .await
            .unwrap();
            save_token_fixture(&url, Some(1), &env).await.unwrap();

            let error = use_server(http_config(&url, None), &env).await.unwrap_err();

            actual.push(format!("{error:#}"));
        }
        drop(guard);
        actual.push(log.text());

        assert!(
            actual.iter().any(|text| text.contains("[hidden]")),
            "{actual:?}"
        );
        for text in actual {
            assert!(!text.contains("old-"), "{text}");
        }
    }

    fn result_fixture(result: Value) -> anyhow::Result<ToolOutput> {
        tool_output(serde_json::from_value(result)?)
    }

    /// Returns the text of a tool result in a request to Anthropic.
    fn sent_to_model(output: ToolOutput) -> Option<String> {
        let result = ToolResult::new("greet")
            .call_id(ToolCallId::new("1"))
            .output(Ok(output));
        let context = Context::default().add_tool_results(vec![result]);
        let request = forge_app::dto::anthropic::Request::try_from(context).unwrap();
        let request = serde_json::to_value(request).unwrap();
        request["messages"][0]["content"][0]["content"]
            .as_str()
            .map(str::to_string)
    }

    #[test]
    fn test_every_kind_of_result_is_text_for_the_model() {
        let fixture = [
            serde_json::json!({"content": [
                {"type": "resource", "resource": {"uri": "file:///a.txt", "text": "content of a"}}
            ]}),
            serde_json::json!({"content": [
                {"type": "resource", "resource": {
                    "uri": "file:///a.zip", "mimeType": "application/zip", "blob": "aGVsbG8="
                }}
            ]}),
            serde_json::json!({"content": [
                {"type": "resource_link", "name": "Report", "uri": "https://example.com/r"}
            ]}),
            serde_json::json!({"content": [
                {"type": "audio", "mimeType": "audio/wav", "data": "aGVsbG8="}
            ]}),
            serde_json::json!({"content": [], "structuredContent": {"count": 2}}),
            serde_json::json!({"content": []}),
            serde_json::json!({
                "content": [{"type": "text", "text": "two"}],
                "structuredContent": {"count": 2}
            }),
        ];

        let actual = fixture.map(|result| sent_to_model(result_fixture(result).unwrap()));

        let expected = [
            "Resource file:///a.txt:\ncontent of a",
            "[Binary resource file:///a.zip (application/zip, 5 bytes) is not shown]",
            "Resource link Report: https://example.com/r",
            "[Audio (audio/wav, 5 bytes) is not shown]",
            r#"{"count":2}"#,
            "The tool returned no content.",
            "two",
        ]
        .map(|text| Some(text.to_string()));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_texts_are_joined_before_the_images() {
        let fixture = serde_json::json!({
            "content": [
                {"type": "image", "mimeType": "image/png", "data": "aGVsbG8="},
                {"type": "text", "text": "one"},
                {"type": "resource_link", "name": "Report", "uri": "https://example.com/r"}
            ],
            "isError": true
        });

        let actual = result_fixture(fixture).unwrap();

        let expected = ToolOutput::from(
            [
                ToolOutput::text("one\nResource link Report: https://example.com/r"),
                ToolOutput::image(Image::new_base64("aGVsbG8=".to_string(), "image/png")),
            ]
            .into_iter(),
        )
        .is_error(true);
        assert_eq!(actual, expected);
    }
}
