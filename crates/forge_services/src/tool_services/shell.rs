use std::path::PathBuf;
use std::sync::Arc;

use anyhow::bail;
use bstr::ByteSlice;
use forge_app::domain::Environment;
use forge_app::{CommandInfra, EnvironmentInfra, ShellOutput, ShellService};
use strip_ansi_escapes::strip;
use tokio::sync::mpsc::Sender;
use tokio::sync::oneshot;

// Strips out the ansi codes from content.
fn strip_ansi(content: String) -> String {
    strip(content.as_bytes()).to_str_lossy().into_owned()
}

/// Prevents potentially harmful operations like absolute path execution and
/// directory changes. Use for file system interaction, running utilities,
/// installing packages, or executing build commands. For operations requiring
/// unrestricted access, advise users to run forge CLI with '-u' flag. Returns
/// complete output including stdout, stderr, and exit code for diagnostic
/// purposes.
pub struct ForgeShell<I> {
    env: Environment,
    infra: Arc<I>,
}

impl<I: EnvironmentInfra> ForgeShell<I> {
    /// Create a new Shell with environment configuration
    pub fn new(infra: Arc<I>) -> Self {
        let env = infra.get_environment();
        Self { env, infra }
    }

    fn validate_command(command: &str) -> anyhow::Result<()> {
        if command.trim().is_empty() {
            bail!("Command string is empty or contains only whitespace");
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl<I: CommandInfra + EnvironmentInfra> ShellService for ForgeShell<I> {
    async fn execute(
        &self,
        command: String,
        cwd: PathBuf,
        keep_ansi: bool,
        display: forge_domain::OutputDisplay,
        env_vars: Option<Vec<String>>,
        description: Option<String>,
        sender: Option<Sender<String>>,
        started: Option<oneshot::Sender<forge_domain::TimeLimit>>,
    ) -> anyhow::Result<ShellOutput> {
        Self::validate_command(&command)?;

        let mut output = match sender {
            Some(sender) => {
                self.infra
                    .execute_command_detached(command, cwd, env_vars, sender)
                    .await?
            }
            None => {
                self.infra
                    .execute_command(command, cwd, display, env_vars, started)
                    .await?
            }
        };

        if !keep_ansi {
            output.stdout = strip_ansi(output.stdout);
            output.stderr = strip_ansi(output.stderr);
        }

        Ok(ShellOutput { output, shell: self.env.shell.clone(), description })
    }
}
#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use async_trait::async_trait;
    use forge_app::domain::{CommandOutput, Environment};
    use forge_app::{CommandInfra, EnvironmentInfra, ShellService};
    use forge_domain::ConfigOperation;
    use pretty_assertions::assert_eq;

    use super::*;

    struct MockCommandInfra {
        expected_env_vars: Option<Vec<String>>,
    }

    #[async_trait]
    impl CommandInfra for MockCommandInfra {
        async fn execute_command(
            &self,
            command: String,
            _working_dir: PathBuf,
            _display: forge_domain::OutputDisplay,
            env_vars: Option<Vec<String>>,
            _started: Option<oneshot::Sender<forge_domain::TimeLimit>>,
        ) -> anyhow::Result<CommandOutput> {
            // Verify that environment variables are passed through correctly
            assert_eq!(env_vars, self.expected_env_vars);

            Ok(CommandOutput {
                stdout: "Mock output".to_string(),
                stderr: "".to_string(),
                command,
                exit_code: Some(0),
            })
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
            _command: String,
            _working_dir: PathBuf,
            _input: String,
            _timeout: std::time::Duration,
        ) -> anyhow::Result<CommandOutput> {
            unimplemented!()
        }

        async fn execute_command_detached(
            &self,
            command: String,
            _working_dir: PathBuf,
            env_vars: Option<Vec<String>>,
            output: Sender<String>,
        ) -> anyhow::Result<CommandOutput> {
            assert_eq!(env_vars, self.expected_env_vars);
            output.send("Mock piece".to_string()).await?;

            Ok(CommandOutput {
                stdout: "\u{1b}[31mDetached output\u{1b}[0m".to_string(),
                stderr: "\u{1b}[31mDetached error\u{1b}[0m".to_string(),
                command,
                exit_code: Some(3),
            })
        }
    }

    impl EnvironmentInfra for MockCommandInfra {
        type Config = forge_config::ForgeConfig;

        fn get_environment(&self) -> Environment {
            use fake::{Fake, Faker};
            Faker.fake()
        }

        fn get_config(&self) -> anyhow::Result<forge_config::ForgeConfig> {
            Ok(forge_config::ForgeConfig::default())
        }

        async fn update_environment(&self, _ops: Vec<ConfigOperation>) -> anyhow::Result<()> {
            unimplemented!()
        }

        fn get_env_var(&self, _key: &str) -> Option<String> {
            None
        }

        fn get_env_vars(&self) -> std::collections::BTreeMap<String, String> {
            std::collections::BTreeMap::new()
        }
    }

    #[tokio::test]
    async fn test_shell_service_forwards_env_vars() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra {
            expected_env_vars: Some(vec!["PATH".to_string(), "HOME".to_string()]),
        }));

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                Some(vec!["PATH".to_string(), "HOME".to_string()]),
                None,
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(actual.output.stdout, "Mock output");
        assert_eq!(actual.output.exit_code, Some(0));
    }

    #[tokio::test]
    async fn test_shell_service_forwards_no_env_vars() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra { expected_env_vars: None }));

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(actual.output.stdout, "Mock output");
        assert_eq!(actual.output.exit_code, Some(0));
    }

    #[tokio::test]
    async fn test_shell_service_forwards_empty_env_vars() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra {
            expected_env_vars: Some(vec![]),
        }));

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                Some(vec![]),
                None,
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(actual.output.stdout, "Mock output");
        assert_eq!(actual.output.exit_code, Some(0));
    }

    #[tokio::test]
    async fn test_shell_service_with_description() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra { expected_env_vars: None }));

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                None,
                Some("Prints hello to stdout".to_string()),
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(actual.output.stdout, "Mock output");
        assert_eq!(actual.output.exit_code, Some(0));
        assert_eq!(
            actual.description,
            Some("Prints hello to stdout".to_string())
        );
    }

    #[tokio::test]
    async fn test_shell_service_without_description() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra { expected_env_vars: None }));

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(actual.output.stdout, "Mock output");
        assert_eq!(actual.output.exit_code, Some(0));
        assert_eq!(actual.description, None);
    }

    #[tokio::test]
    async fn test_shell_service_with_sender_runs_a_detached_command() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra {
            expected_env_vars: Some(vec!["PATH".to_string()]),
        }));
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);

        let actual = fixture
            .execute(
                "echo hello".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                Some(vec!["PATH".to_string()]),
                None,
                Some(sender),
                None,
            )
            .await
            .unwrap();

        let expected = CommandOutput {
            stdout: "Detached output".to_string(),
            stderr: "Detached error".to_string(),
            command: "echo hello".to_string(),
            exit_code: Some(3),
        };
        assert_eq!(actual.output, expected);
        assert_eq!(receiver.recv().await, Some("Mock piece".to_string()));
        assert_eq!(receiver.recv().await, None);
    }

    #[tokio::test]
    async fn test_shell_service_with_sender_rejects_an_empty_command() {
        let fixture = ForgeShell::new(Arc::new(MockCommandInfra { expected_env_vars: None }));
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);

        let actual = fixture
            .execute(
                " ".to_string(),
                PathBuf::from("."),
                false,
                forge_domain::OutputDisplay::Plain,
                None,
                None,
                Some(sender),
                None,
            )
            .await
            .unwrap_err()
            .to_string();

        let expected = "Command string is empty or contains only whitespace";
        assert_eq!(actual, expected);
    }
}
