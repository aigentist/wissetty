use std::path::Path;

use aho_corasick::{AhoCorasick, MatchKind};
use forge_domain::{McpServerConfig, ToolOutput, ToolValue};

/// Text that replaces a hidden value.
const HIDDEN: &str = "[hidden]";

/// Shorter values stay, because replacing them would make texts unreadable.
const MIN_CHARS: usize = 4;

/// Hides the configuration of one MCP server in texts that are logged or
/// stored, because it often has credentials and the server can repeat it.
#[derive(Default)]
pub(crate) struct McpRedaction {
    values: Vec<String>,
}

impl McpRedaction {
    /// Collects the values to hide.
    ///
    /// # Arguments
    /// * `config` - The configuration of the server with resolved templates
    pub(crate) fn new(config: &McpServerConfig) -> Self {
        let mut redaction = Self::default();
        match config {
            McpServerConfig::Stdio(stdio) => {
                // A name such as `npx` is not private and explains an error
                if Path::new(&stdio.command).is_absolute() {
                    redaction.add(&stdio.command);
                }
                for arg in &stdio.args {
                    redaction.add(arg);
                    if let Some((_, value)) = arg.split_once('=') {
                        redaction.add(value);
                    }
                }
                stdio.env.values().for_each(|value| redaction.add(value));
            }
            McpServerConfig::Http(http) => {
                redaction.add_url(&http.url);
                for (name, value) in &http.headers {
                    redaction.add(value);
                    if name.eq_ignore_ascii_case("authorization")
                        && let Some((_, credentials)) = value.trim().split_once(' ')
                    {
                        redaction.add(credentials);
                    }
                }
                if let Some(secret) = http.oauth_config().and_then(|o| o.client_secret.as_ref()) {
                    redaction.add(secret);
                }
            }
        }
        redaction
    }

    /// Adds a value, also in the form it has inside a JSON string, and each of
    /// its lines, because logs are written line by line.
    pub(crate) fn add(&mut self, value: &str) {
        for text in std::iter::once(value).chain(value.lines()) {
            let text = text.trim();
            if text.chars().count() < MIN_CHARS {
                continue;
            }
            let json = serde_json::Value::from(text).to_string();
            if let Some(escaped) = json.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                self.values.push(escaped.to_string());
            }
            self.values.push(text.to_string());
        }
    }

    /// Adds a URL as written and as HTTP errors show it, and the parts of it
    /// that can be credentials.
    fn add_url(&mut self, text: &str) {
        self.add(text);
        let Ok(mut url) = text.parse::<url::Url>() else {
            return;
        };
        self.add(url.as_str());
        for (_, value) in url.query_pairs() {
            self.add(&value);
        }
        for pair in url.query().unwrap_or_default().split('&') {
            if let Some((_, value)) = pair.split_once('=') {
                self.add(value);
            }
        }
        if let Some(password) = url.password() {
            self.add(password);
        }
        // HTTP errors show the URL without the login
        if url.set_username("").is_ok() && url.set_password(None).is_ok() {
            self.add(url.as_str());
        }
    }

    /// Returns the text with all values replaced.
    pub(crate) fn text(&self, text: &str) -> String {
        let matcher = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&self.values);
        // Fails only for gigabytes of values
        let Ok(matcher) = matcher else {
            return HIDDEN.to_string();
        };
        let mut hidden = String::with_capacity(text.len());
        matcher.replace_all_with(text, &mut hidden, |_, _, hidden| {
            hidden.push_str(HIDDEN);
            true
        });
        hidden
    }

    /// Returns an error with the same chain of messages and all values
    /// replaced. The types of the errors are lost.
    pub(crate) fn error(&self, error: &anyhow::Error) -> anyhow::Error {
        let mut causes: Vec<_> = error
            .chain()
            .map(|cause| self.text(&cause.to_string()))
            .collect();
        let root = causes.pop().unwrap_or_default();
        causes
            .into_iter()
            .rev()
            .fold(anyhow::Error::msg(root), anyhow::Error::context)
    }

    /// Returns the result of a tool with all values replaced in its texts.
    pub(crate) fn output(&self, mut output: ToolOutput) -> ToolOutput {
        for value in &mut output.values {
            if let ToolValue::Text(text) = value {
                *text = self.text(text);
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use anyhow::Context;
    use forge_domain::{McpHttpServer, McpOAuthConfig, McpOAuthSetting, McpStdioServer};
    use pretty_assertions::assert_eq;

    use super::*;

    fn stdio_fixture() -> McpRedaction {
        let env = [
            ("KEY", "say \"secret\""),
            ("PEM", "first\nsecond"),
            ("N", "1"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()));
        McpRedaction::new(&McpServerConfig::Stdio(
            McpStdioServer::default()
                .command("/opt/private/server")
                .args(vec!["--token=abcd".to_string(), "-y".to_string()])
                .env(BTreeMap::from(env)),
        ))
    }

    fn http_fixture() -> McpRedaction {
        let headers = [("Authorization", "Bearer token-1"), ("X-Key", "key-1")]
            .map(|(name, value)| (name.to_string(), value.to_string()));
        McpRedaction::new(&McpServerConfig::Http(
            McpHttpServer::default()
                .url("https://user:pass@example.com?key=a%2Fbcd")
                .headers(BTreeMap::from(headers))
                .oauth(McpOAuthSetting::Configured(
                    McpOAuthConfig::default().client_secret("client-secret"),
                )),
        ))
    }

    #[test]
    fn test_values_of_a_local_server_are_hidden() {
        let fixture = [
            "/opt/private/server failed",
            "unknown --token=abcd",
            "wrong abcd",
            r#"say "secret""#,
            r#"{"key":"say \"secret\""}"#,
            "first\nsecond",
            r"first\nsecond",
            "only second",
            "-y 1 stays",
        ];

        let actual = fixture.map(|text| stdio_fixture().text(text));

        let expected = [
            "[hidden] failed",
            "unknown [hidden]",
            "wrong [hidden]",
            "[hidden]",
            r#"{"key":"[hidden]"}"#,
            "[hidden]",
            "[hidden]",
            "only [hidden]",
            "-y 1 stays",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_name_of_a_command_stays() {
        let fixture = McpRedaction::new(&McpServerConfig::new_stdio("node", vec![], None));

        let actual = fixture.text("node not found");

        let expected = "node not found";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_values_of_a_remote_server_are_hidden() {
        let fixture = [
            "at https://user:pass@example.com?key=a%2Fbcd",
            "at https://example.com/?key=a%2Fbcd",
            "a/bcd or a%2Fbcd",
            "Bearer token-1",
            "token-1, key-1, client-secret, pass",
        ];

        let actual = fixture.map(|text| http_fixture().text(text));

        let expected = [
            "at [hidden]",
            "at [hidden]",
            "[hidden] or [hidden]",
            "[hidden]",
            "[hidden], [hidden], [hidden], [hidden]",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_error_keeps_its_chain() {
        let fixture = Err::<(), _>(anyhow::anyhow!("key-1 is wrong"))
            .context("request with key-1")
            .context("call failed")
            .unwrap_err();

        let actual = http_fixture().error(&fixture);

        let expected = ["call failed", "request with [hidden]", "[hidden] is wrong"];
        assert_eq!(
            actual.chain().map(ToString::to_string).collect::<Vec<_>>(),
            expected
        );
    }
}
