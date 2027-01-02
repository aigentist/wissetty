use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bstr::ByteSlice;
use forge_app::CommandInfra;
use forge_domain::{
    CommandOutput, ConsoleWriter as OutputPrinterTrait, Environment, OutputDisplay, TimeLimit,
    detail_prefix,
};
use forge_select::TerminalUser;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc::Sender;
use tokio::sync::{Mutex, oneshot, watch};
use tokio::time::Instant;

use crate::console::StdConsoleWriter;
use crate::indented_output::IndentedOutput;
use crate::process_tree::{DetachedChild, ProcessTreeGuard, TimeLimitGuard};

/// How long the output is still read after a command has ended. A background
/// process that the command started can keep the output open for much longer.
const OUTPUT_GRACE_PERIOD: Duration = Duration::from_secs(1);

/// Most bytes that are kept from each output stream of a command.
const MAX_CAPTURED_BYTES: usize = 10 * 1024 * 1024;

/// Variables that make common programs print colors although their output is
/// not a terminal.
const COLOR_VARIABLES: [(&str, &str); 6] = [
    ("CLICOLOR_FORCE", "1"),
    ("FORCE_COLOR", "true"),
    ("SBT_OPTS", "-Dsbt.color=always"),
    ("JAVA_OPTS", "-Dsbt.color=always"),
    ("GIT_CONFIG_PARAMETERS", "'color.ui=always'"),
    ("GREP_OPTIONS", "--color=always"),
];

/// Returns the color variables to add to the environment of a command.
/// Variables of the user are kept, and a `NO_COLOR` that is not empty turns
/// all of them off.
///
/// # Arguments
/// * `user_variable` - Looks up a variable in the environment of the user.
fn color_variables(
    user_variable: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, &'static str)> {
    if user_variable("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return Vec::new();
    }

    COLOR_VARIABLES
        .into_iter()
        .filter(|(name, _)| user_variable(name).is_none())
        .collect()
}

/// Service for executing shell commands
#[derive(Clone, Debug)]
pub struct ForgeCommandExecutorService {
    env: Environment,
    output_printer: Arc<StdConsoleWriter>,

    // Mutex to ensure that only one command is executed at a time
    ready: Arc<Mutex<()>>,
}

impl ForgeCommandExecutorService {
    pub fn new(env: Environment, output_printer: Arc<StdConsoleWriter>) -> Self {
        Self { env, output_printer, ready: Arc::new(Mutex::new(())) }
    }

    /// Creates the command that runs a command line in the configured shell.
    fn shell_command(&self, command_str: &str, working_dir: &Path) -> Command {
        let is_windows = cfg!(target_os = "windows");
        let mut command = Command::new(self.env.shell.as_str());

        let parameter = if is_windows { "/C" } else { "-c" };
        command.arg(parameter);

        #[cfg(windows)]
        command.raw_arg(command_str);
        #[cfg(unix)]
        command.arg(command_str);

        tracing::info!(command = command_str, "Executing command");

        command.kill_on_drop(true);

        // Set the working directory
        command.current_dir(working_dir);

        command
    }

    fn prepare_command(
        &self,
        command_str: &str,
        working_dir: &Path,
        env_vars: Option<Vec<String>>,
    ) -> Command {
        let mut command = self.shell_command(command_str, working_dir);

        command.envs(color_variables(|name| std::env::var_os(name)));

        // Configure the command for output
        command
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        // Set requested environment variables
        if let Some(env_vars) = env_vars {
            for env_var in env_vars {
                if let Ok(value) = std::env::var(&env_var) {
                    command.env(&env_var, value);
                    tracing::debug!(env_var = %env_var, "Set environment variable from system");
                } else {
                    tracing::warn!(env_var = %env_var, "Environment variable not found in system");
                }
            }
        }

        command
    }

    /// Internal method to execute commands with streaming to console
    async fn execute_command_internal(
        &self,
        command: String,
        working_dir: &Path,
        display: OutputDisplay,
        env_vars: Option<Vec<String>>,
        started: Option<oneshot::Sender<TimeLimit>>,
    ) -> anyhow::Result<CommandOutput> {
        let ready = self.ready.lock().await;
        let terminal_user = TerminalUser::enter().await;
        let time_limit = TimeLimit::default();
        if let Some(started) = started {
            let _ = started.send(time_limit.clone());
        }

        let mut prepared_command = self.prepare_command(&command, working_dir, env_vars);

        // An interactive shell in the command could suspend this program
        #[cfg(unix)]
        let terminal = crate::terminal_guard::TerminalGuard::new();

        // Spawn the command
        let mut child = prepared_command.spawn()?;

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();

        // Dropped before the pipes: closing them could end the command before
        // its children are found
        let mut guard = TimeLimitGuard::new(child.id(), time_limit);

        let (ended, _) = watch::channel(false);
        let wait = async {
            let status = child.wait().await;
            guard.disarm();
            ended.send_replace(true);
            status
        };

        // Stream the output of the command to stdout and stderr concurrently
        let (status, stdout_buffer, stderr_buffer) = match display {
            OutputDisplay::Silent => tokio::try_join!(
                wait,
                stream(&mut stdout_pipe, io::sink(), ended.subscribe()),
                stream(&mut stderr_pipe, io::sink(), ended.subscribe())
            )?,
            OutputDisplay::Indented { depth } => {
                let width = terminal_size::terminal_size().map_or(80, |(width, _)| width.0.into());
                let (mut stdout_writer, mut stderr_writer) = IndentedOutput::pair(
                    OutputPrinterWriter::stdout(self.output_printer.clone()),
                    OutputPrinterWriter::stderr(self.output_printer.clone()),
                    detail_prefix(depth),
                    (
                        io::stdout().is_terminal().then_some(width),
                        io::stderr().is_terminal().then_some(width),
                    ),
                );
                let result = tokio::try_join!(
                    wait,
                    stream(&mut stdout_pipe, &mut stdout_writer, ended.subscribe()),
                    stream(&mut stderr_pipe, &mut stderr_writer, ended.subscribe())
                )?;
                // The command has run, so its result counts more than the
                // display
                let _ = stdout_writer.finish();
                let _ = stderr_writer.finish();
                result
            }
            OutputDisplay::Plain => {
                let stdout_writer = OutputPrinterWriter::stdout(self.output_printer.clone());
                let stderr_writer = OutputPrinterWriter::stderr(self.output_printer.clone());
                let result = tokio::try_join!(
                    wait,
                    stream(&mut stdout_pipe, stdout_writer, ended.subscribe()),
                    stream(&mut stderr_pipe, stderr_writer, ended.subscribe())
                )?;

                // If the command's stdout did not end with a newline, the
                // terminal cursor is left mid-line. Write a newline so that
                // subsequent output (e.g. the LLM response) starts on a fresh
                // line.
                if result.1.last() != Some(&b'\n') && !result.1.is_empty() {
                    let _ = self.output_printer.write(b"\n");
                    let _ = self.output_printer.flush();
                }

                result
            }
        };

        // This happens after `try_join` due to <https://github.com/tokio-rs/tokio/issues/4309>
        // A background process may still write to the pipes. Closing them would
        // end it with a broken pipe, so the rest is read and thrown away.
        discard_rest(stdout_pipe);
        discard_rest(stderr_pipe);

        // The next command creates its own guard, so this one has to end first
        #[cfg(unix)]
        drop(terminal);
        drop(terminal_user);
        drop(ready);

        Ok(CommandOutput {
            stdout: stdout_buffer.to_str_lossy().into_owned(),
            stderr: stderr_buffer.to_str_lossy().into_owned(),
            exit_code: status.code(),
            command,
        })
    }
}

/// Writer that delegates to OutputPrinter for synchronized writes.
struct OutputPrinterWriter {
    printer: Arc<StdConsoleWriter>,
    is_stdout: bool,
}

impl OutputPrinterWriter {
    fn stdout(printer: Arc<StdConsoleWriter>) -> Self {
        Self { printer, is_stdout: true }
    }

    fn stderr(printer: Arc<StdConsoleWriter>) -> Self {
        Self { printer, is_stdout: false }
    }
}

impl Write for OutputPrinterWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.is_stdout {
            self.printer.write(buf)
        } else {
            self.printer.write_err(buf)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.is_stdout {
            self.printer.flush()
        } else {
            self.printer.flush_err()
        }
    }
}

/// Output of a command with an upper limit for its size. Keeps the start and
/// the end and leaves out the middle.
struct CapturedOutput {
    half_limit: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    omitted: usize,
}

impl CapturedOutput {
    /// Creates an empty output that keeps at most `limit` bytes.
    fn new(limit: usize) -> Self {
        Self {
            half_limit: limit / 2,
            head: Vec::new(),
            tail: VecDeque::new(),
            omitted: 0,
        }
    }

    /// Adds the next bytes and drops the oldest ones after the start if the
    /// limit is exceeded.
    fn push(&mut self, chunk: &[u8]) {
        let free = self.half_limit.saturating_sub(self.head.len());
        let (head, tail) = chunk.split_at(free.min(chunk.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(tail);

        let excess = self.tail.len().saturating_sub(self.half_limit);
        self.tail.drain(..excess);
        self.omitted = self.omitted.saturating_add(excess);
    }

    /// Returns the output. If bytes were left out, a line in their place says
    /// how many. Characters cut in half at that place are left out too.
    fn into_bytes(mut self) -> Vec<u8> {
        if self.omitted == 0 {
            self.head.extend(self.tail);
            return self.head;
        }

        let cut_end = ByteSlice::utf8_chunks(self.head.as_slice())
            .last()
            .filter(|chunk| chunk.incomplete())
            .map_or(0, |chunk| chunk.invalid().len());
        self.head.truncate(self.head.len().saturating_sub(cut_end));

        // A character has at most three continuation bytes (0b10xxxxxx)
        let cut_start = self
            .tail
            .iter()
            .take(3)
            .take_while(|byte| **byte & 0b1100_0000 == 0b1000_0000)
            .count();
        self.tail.drain(..cut_start);

        let omitted = self.omitted.saturating_add(cut_end + cut_start);
        self.head
            .extend_from_slice(format!("\n[... {omitted} bytes omitted ...]\n").as_bytes());
        self.head.extend(self.tail);
        self.head
    }
}

/// Reads the rest of the output in the background, until its end.
fn discard_rest<A: AsyncRead + Unpin + Send + 'static>(pipe: Option<A>) {
    if let Some(mut pipe) = pipe {
        tokio::spawn(async move { tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await });
    }
}

/// Gets the decoded output of a command while the command runs.
trait OutputTarget {
    /// Whether the time for writing is added to [`OUTPUT_GRACE_PERIOD`],
    /// because output that the command has already written would be lost
    /// otherwise.
    const EXTENDS_GRACE_PERIOD: bool;

    /// Takes the next piece of valid UTF-8 text.
    fn write_text(&mut self, text: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
}

impl<W: Write + Send> OutputTarget for W {
    const EXTENDS_GRACE_PERIOD: bool = false;

    async fn write_text(&mut self, text: &[u8]) -> io::Result<()> {
        self.write_all(text)?;
        // note: flush is necessary else we get the cursor could not be
        // found error.
        self.flush()
    }
}

/// Sends the output of a command to a channel. Waits while the channel is full,
/// and drops the output when nobody receives it any more.
struct OutputPieces(Sender<String>);

impl OutputTarget for OutputPieces {
    const EXTENDS_GRACE_PERIOD: bool = true;

    async fn write_text(&mut self, text: &[u8]) -> io::Result<()> {
        let _ = self.0.send(text.to_str_lossy().into_owned()).await;
        Ok(())
    }
}

/// Waits until [`OUTPUT_GRACE_PERIOD`] after `ended` became true. Keeps the end
/// of the period in `deadline`, so a new call continues a cancelled one.
async fn grace_period_over(ended: &mut watch::Receiver<bool>, deadline: &mut Option<Instant>) {
    let deadline = match *deadline {
        Some(deadline) => deadline,
        None => {
            let _ = ended.wait_for(|ended| *ended).await;
            *deadline.insert(Instant::now() + OUTPUT_GRACE_PERIOD)
        }
    };
    tokio::time::sleep_until(deadline).await;
}

/// Reads the output from A and writes it to the target. Stops at the end of the
/// output, or [`OUTPUT_GRACE_PERIOD`] after `ended` became true. Returns the
/// output shortened to [`MAX_CAPTURED_BYTES`].
async fn stream<A: AsyncReadExt + Unpin, T: OutputTarget>(
    io: &mut Option<A>,
    mut target: T,
    mut ended: watch::Receiver<bool>,
) -> io::Result<Vec<u8>> {
    let mut deadline = None;
    let mut output = CapturedOutput::new(MAX_CAPTURED_BYTES);
    if let Some(io) = io.as_mut() {
        let mut buff = [0; 1024];
        // Carry incomplete trailing UTF-8 codepoint bytes across reads —
        // Windows console stdio rejects even one byte of a split
        // codepoint.
        let mut pending = Vec::<u8>::new();
        loop {
            let n = tokio::select! {
                n = io.read(&mut buff) => n?,
                _ = grace_period_over(&mut ended, &mut deadline) => break,
            };
            if n == 0 {
                break;
            }
            let chunk = buff.get(..n).unwrap_or(&[]);
            output.push(chunk);

            let mut working = std::mem::take(&mut pending);
            working.extend_from_slice(chunk);
            let mut text = Vec::new();
            pending = write_lossy_utf8(&mut text, &working)?;
            if !text.is_empty() {
                let start = Instant::now();
                target.write_text(&text).await?;
                if T::EXTENDS_GRACE_PERIOD
                    && let Some(deadline) = deadline.as_mut()
                {
                    *deadline += start.elapsed();
                }
            }
        }
        // Flush dangling bytes from a stream that ended mid-codepoint.
        if !pending.is_empty() {
            target.write_text(pending.to_str_lossy().as_bytes()).await?;
        }
    }
    Ok(output.into_bytes())
}

/// Writes `buf` as valid UTF-8 (invalid bytes → `U+FFFD`) and returns any
/// incomplete trailing codepoint bytes for the caller to carry into the next
/// chunk.
fn write_lossy_utf8<W: Write>(writer: &mut W, buf: &[u8]) -> io::Result<Vec<u8>> {
    let mut chunks = ByteSlice::utf8_chunks(buf).peekable();

    while let Some(chunk) = chunks.next() {
        writer.write_all(chunk.valid().as_bytes())?;

        if !chunk.invalid().is_empty() {
            if chunk.incomplete() && chunks.peek().is_none() {
                return Ok(chunk.invalid().to_vec());
            }
            writer.write_all("\u{FFFD}".as_bytes())?;
        }
    }

    Ok(Vec::new())
}

/// The implementation for CommandExecutorService
#[async_trait::async_trait]
impl CommandInfra for ForgeCommandExecutorService {
    async fn execute_command(
        &self,
        command: String,
        working_dir: PathBuf,
        display: OutputDisplay,
        env_vars: Option<Vec<String>>,
        started: Option<oneshot::Sender<TimeLimit>>,
    ) -> anyhow::Result<CommandOutput> {
        self.execute_command_internal(command, &working_dir, display, env_vars, started)
            .await
    }

    async fn execute_command_raw(
        &self,
        command: &str,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
    ) -> anyhow::Result<std::process::ExitStatus> {
        let mut prepared_command = self.prepare_command(command, &working_dir, env_vars);

        // overwrite the stdin, stdout and stderr to inherit
        prepared_command
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit());

        Ok(prepared_command.spawn()?.wait().await?)
    }

    async fn execute_command_with_input(
        &self,
        command: String,
        working_dir: PathBuf,
        input: String,
        timeout: Duration,
    ) -> anyhow::Result<CommandOutput> {
        let mut prepared_command = self.shell_command(&command, &working_dir);
        prepared_command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        prepared_command.process_group(0);

        let mut child = prepared_command.spawn()?;
        // Declared after the child to be dropped before it
        let mut guard = ProcessTreeGuard::new(child.id());

        let mut stdin_pipe = child.stdin.take();
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();

        let (ended, _) = watch::channel(false);
        let wait = async {
            let status = child.wait().await;
            guard.disarm();
            ended.send_replace(true);
            status
        };

        let mut input_ended = ended.subscribe();
        let write_input = async {
            if let Some(mut pipe) = stdin_pipe.take() {
                // A command may end or close its input without reading it
                tokio::select! {
                    _ = pipe.write_all(input.as_bytes()) => {}
                    _ = input_ended.wait_for(|ended| *ended) => {}
                }
            }
            Ok(())
        };

        let (status, (), stdout_buffer, stderr_buffer) = tokio::time::timeout(timeout, async {
            tokio::try_join!(
                wait,
                write_input,
                stream(&mut stdout_pipe, io::sink(), ended.subscribe()),
                stream(&mut stderr_pipe, io::sink(), ended.subscribe())
            )
        })
        .await
        .map_err(|_| anyhow::anyhow!("timed out after {} seconds", timeout.as_secs()))??;

        discard_rest(stdout_pipe);
        discard_rest(stderr_pipe);

        Ok(CommandOutput {
            stdout: stdout_buffer.to_str_lossy().into_owned(),
            stderr: stderr_buffer.to_str_lossy().into_owned(),
            exit_code: status.code(),
            command,
        })
    }

    async fn execute_command_detached(
        &self,
        command: String,
        working_dir: PathBuf,
        env_vars: Option<Vec<String>>,
        output: Sender<String>,
    ) -> anyhow::Result<CommandOutput> {
        let mut prepared_command = self.prepare_command(&command, &working_dir, env_vars);
        let mut child = DetachedChild::spawn(&mut prepared_command)?;

        let mut stdout_pipe = child.child_mut().stdout.take();
        let mut stderr_pipe = child.child_mut().stderr.take();

        let (ended, _) = watch::channel(false);
        let wait = async {
            let status = child.wait().await;
            ended.send_replace(true);
            status
        };

        let stdout_pieces = OutputPieces(output.clone());
        let stderr_pieces = OutputPieces(output);
        let (status, stdout_buffer, stderr_buffer) = tokio::try_join!(
            wait,
            stream(&mut stdout_pipe, stdout_pieces, ended.subscribe()),
            stream(&mut stderr_pipe, stderr_pieces, ended.subscribe())
        )?;

        discard_rest(stdout_pipe);
        discard_rest(stderr_pipe);

        Ok(CommandOutput {
            stdout: stdout_buffer.to_str_lossy().into_owned(),
            stderr: stderr_buffer.to_str_lossy().into_owned(),
            exit_code: status.code(),
            command,
        })
    }
}

#[cfg(test)]
mod tests {

    use pretty_assertions::assert_eq;

    use super::*;
    #[cfg(unix)]
    use crate::test_process::{
        child_pid, command_with_child, ends, is_in_terminal, is_running, run_in_terminal,
    };

    fn test_env() -> Environment {
        use fake::{Fake, Faker};
        let fixture: Environment = Faker.fake();
        fixture.shell(
            if cfg!(target_os = "windows") {
                "cmd"
            } else {
                "bash"
            }
            .to_string(),
        )
    }

    fn test_printer() -> Arc<StdConsoleWriter> {
        Arc::new(StdConsoleWriter::default())
    }

    #[test]
    fn test_color_variables_without_user_variables() {
        let fixture = |_: &str| None;

        let actual = color_variables(fixture);

        let expected = COLOR_VARIABLES.to_vec();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_color_variables_keep_user_variables() {
        let fixture = |name: &str| match name {
            "JAVA_OPTS" => Some(OsString::from("-Xmx4g")),
            "FORCE_COLOR" => Some(OsString::from("0")),
            "NO_COLOR" => Some(OsString::new()),
            _ => None,
        };

        let actual = color_variables(fixture);

        let expected = vec![
            ("CLICOLOR_FORCE", "1"),
            ("SBT_OPTS", "-Dsbt.color=always"),
            ("GIT_CONFIG_PARAMETERS", "'color.ui=always'"),
            ("GREP_OPTIONS", "--color=always"),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_color_variables_with_no_color() {
        let fixture = |name: &str| (name == "NO_COLOR").then(|| OsString::from("1"));

        let actual = color_variables(fixture);

        let expected = Vec::new();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_command_executor() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = "echo 'hello world'";
        let dir = ".";

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join(dir),
                OutputDisplay::Plain,
                None,
                None,
            )
            .await
            .unwrap();

        let mut expected = CommandOutput {
            stdout: "hello world\n".to_string(),
            stderr: "".to_string(),
            command: "echo \"hello world\"".into(),
            exit_code: Some(0),
        };

        if cfg!(target_os = "windows") {
            expected.stdout = format!("'{}'", expected.stdout);
        }

        assert_eq!(actual.stdout.trim(), expected.stdout.trim());
        assert_eq!(actual.stderr, expected.stderr);
        assert_eq!(actual.success(), expected.success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_display_does_not_change_the_result() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let command = r"printf 'a\nb\rc\r\n\033[31md'; printf 'problem' >&2; exit 3";
        let displays = [
            OutputDisplay::Silent,
            OutputDisplay::Plain,
            OutputDisplay::Indented { depth: 1 },
        ];

        let mut actual = Vec::new();
        for display in displays {
            let output = fixture
                .execute_command(command.to_string(), PathBuf::from("."), display, None, None)
                .await
                .unwrap();
            actual.push(output);
        }

        let output = CommandOutput {
            command: command.to_string(),
            stdout: "a\nb\rc\r\n\u{1b}[31md".to_string(),
            stderr: "problem".to_string(),
            exit_code: Some(3),
        };
        let expected = vec![output; 3];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_command_executor_with_env_vars_success() {
        // Set up test environment variables
        unsafe {
            std::env::set_var("TEST_ENV_VAR", "test_value");
            std::env::set_var("ANOTHER_TEST_VAR", "another_value");
        }

        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = if cfg!(target_os = "windows") {
            "echo %TEST_ENV_VAR%"
        } else {
            "echo $TEST_ENV_VAR"
        };

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join("."),
                OutputDisplay::Plain,
                Some(vec!["TEST_ENV_VAR".to_string()]),
                None,
            )
            .await
            .unwrap();

        assert!(actual.success());
        assert!(actual.stdout.contains("test_value"));

        // Clean up
        unsafe {
            std::env::remove_var("TEST_ENV_VAR");
            std::env::remove_var("ANOTHER_TEST_VAR");
        }
    }

    #[tokio::test]
    async fn test_command_executor_with_missing_env_vars() {
        unsafe {
            std::env::remove_var("MISSING_ENV_VAR");
        }

        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = if cfg!(target_os = "windows") {
            "echo %MISSING_ENV_VAR%"
        } else {
            "echo ${MISSING_ENV_VAR:-default_value}"
        };

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join("."),
                OutputDisplay::Plain,
                Some(vec!["MISSING_ENV_VAR".to_string()]),
                None,
            )
            .await
            .unwrap();

        // Should still succeed even with missing env vars
        assert!(actual.success());
    }

    #[tokio::test]
    async fn test_command_executor_with_empty_env_list() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = "echo 'no env vars'";

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join("."),
                OutputDisplay::Plain,
                Some(vec![]),
                None,
            )
            .await
            .unwrap();

        assert!(actual.success());
        assert!(actual.stdout.contains("no env vars"));
    }

    #[tokio::test]
    async fn test_command_executor_with_multiple_env_vars() {
        unsafe {
            std::env::set_var("FIRST_VAR", "first");
            std::env::set_var("SECOND_VAR", "second");
        }

        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = if cfg!(target_os = "windows") {
            "echo %FIRST_VAR% %SECOND_VAR%"
        } else {
            "echo $FIRST_VAR $SECOND_VAR"
        };

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join("."),
                OutputDisplay::Plain,
                Some(vec!["FIRST_VAR".to_string(), "SECOND_VAR".to_string()]),
                None,
            )
            .await
            .unwrap();

        assert!(actual.success());
        assert!(actual.stdout.contains("first"));
        assert!(actual.stdout.contains("second"));

        // Clean up
        unsafe {
            std::env::remove_var("FIRST_VAR");
            std::env::remove_var("SECOND_VAR");
        }
    }

    #[tokio::test]
    async fn test_command_executor_silent() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let cmd = "echo 'silent test'";
        let dir = ".";

        let actual = fixture
            .execute_command(
                cmd.to_string(),
                PathBuf::new().join(dir),
                OutputDisplay::Silent,
                None,
                None,
            )
            .await
            .unwrap();

        let mut expected = CommandOutput {
            stdout: "silent test\n".to_string(),
            stderr: "".to_string(),
            command: "echo \"silent test\"".into(),
            exit_code: Some(0),
        };

        if cfg!(target_os = "windows") {
            expected.stdout = format!("'{}'", expected.stdout);
        }

        // The output should still be captured in the CommandOutput
        assert_eq!(actual.stdout.trim(), expected.stdout.trim());
        assert_eq!(actual.stderr, expected.stderr);
        assert_eq!(actual.success(), expected.success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_background_process_does_not_block_commands() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let start = std::time::Instant::now();

        let mut actual = Vec::new();
        for command in ["sleep 8 & echo first; echo problem >&2", "echo second"] {
            let output = fixture
                .execute_command(
                    command.to_string(),
                    PathBuf::from("."),
                    OutputDisplay::Silent,
                    None,
                    None,
                )
                .await
                .unwrap();
            actual.push((output.stdout, output.stderr, output.exit_code));
        }

        let expected = vec![
            ("first\n".to_string(), "problem\n".to_string(), Some(0)),
            ("second\n".to_string(), String::new(), Some(0)),
        ];
        assert_eq!(actual, expected);
        let elapsed = start.elapsed();
        assert!(elapsed.as_secs() < 5, "took {elapsed:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_background_process_can_write_after_the_command() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let dir = tempfile::tempdir().unwrap();
        let command = "(sleep 3; echo late; echo late >&2; touch survived) & echo started";

        let actual = fixture
            .execute_command(
                command.to_string(),
                dir.path().to_path_buf(),
                OutputDisplay::Silent,
                None,
                None,
            )
            .await
            .unwrap()
            .stdout;

        let expected = "started\n";
        assert_eq!(actual, expected);
        let survived = dir.path().join("survived");
        for _ in 0..100 {
            if survived.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(survived.exists());
    }

    /// Runs a command that writes the id of a child process to the file `pid`,
    /// and drops the call once the child runs. Returns whether the child ends.
    #[cfg(unix)]
    async fn child_ends(command: &str, is_time_over: bool) -> bool {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let (started, has_started) = oneshot::channel();
        let call = fixture.execute_command(
            command.to_string(),
            dir.path().to_path_buf(),
            OutputDisplay::Silent,
            None,
            Some(started),
        );
        let child = async {
            let time_limit = has_started.await.unwrap();
            let child = child_pid(&pid_file).await;
            if is_time_over {
                time_limit.end();
            }
            child
        };
        let child = tokio::select! {
            child = child => Some(child),
            _ = call => None,
        }
        .expect("The command should still run");

        let ended = ends(child).await;
        let _ = nix::sys::signal::kill(child, nix::sys::signal::Signal::SIGKILL);
        ended
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_time_limit_ends_the_processes_of_a_command() {
        let fixture = [
            "echo partial; (sleep 60 & echo $! > pid; wait) | cat",
            // A closed pipe ends a shell that writes all the time
            "sleep 60 & echo $! > pid; while :; do echo output; done",
            // Job control gives the child a process group of its own
            "set -m; sleep 60 & echo $! > pid; wait",
        ];

        let mut actual = Vec::new();
        for command in fixture {
            actual.push(child_ends(command, true).await);
        }

        let expected = vec![true, true, true];
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_dropped_command_leaves_its_processes_before_the_time_limit() {
        let fixture = "(sleep 60 & echo $! > pid; wait) | cat";

        let actual = child_ends(fixture, false).await;

        assert!(!actual);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_time_limit_takes_the_terminal_back_from_a_shell() {
        if is_in_terminal() {
            let fixture = "bash --norc -ic 'sleep 60 & echo $! > pid; wait'; true";

            let actual = child_ends(fixture, true).await;

            assert!(actual);
            let terminal = std::fs::File::open("/dev/tty").unwrap();
            let actual = nix::unistd::tcgetpgrp(&terminal);
            let expected = Ok(nix::unistd::getpgrp());
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "executor::tests::test_time_limit_takes_the_terminal_back_from_a_shell",
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_has_not_started_while_it_waits_for_another() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let dir = tempfile::tempdir().unwrap();
        let run = |command: &str, started| {
            let (fixture, command) = (fixture.clone(), command.to_string());
            let dir = dir.path().to_path_buf();
            tokio::spawn(async move {
                fixture
                    .execute_command(command, dir, OutputDisplay::Silent, None, Some(started))
                    .await
            })
        };
        let (started, first_started) = oneshot::channel();
        let first = run("until [ -e go ]; do sleep 0.05; done", started);
        tokio::time::timeout(Duration::from_secs(10), first_started)
            .await
            .expect("The first command should report its start")
            .unwrap();
        let (started, mut second_started) = oneshot::channel();
        let second = run("echo second", started);

        tokio::time::sleep(Duration::from_millis(200)).await;
        let while_waiting = second_started.try_recv();
        std::fs::write(dir.path().join("go"), "").unwrap();
        first.await.unwrap().unwrap();
        let output = second.await.unwrap().unwrap().stdout;

        let actual = (
            while_waiting.map(drop),
            second_started.try_recv().map(drop),
            output,
        );
        let expected = (
            Err(oneshot::error::TryRecvError::Empty),
            Ok(()),
            "second\n".to_string(),
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_stream_limits_captured_output_but_writes_all() {
        let fixture = vec![b'x'; MAX_CAPTURED_BYTES + 5000];
        let mut written = Vec::new();
        let (_running, ended) = watch::channel(false);

        let captured = stream(&mut Some(fixture.as_slice()), &mut written, ended)
            .await
            .unwrap();

        let half = "x".repeat(MAX_CAPTURED_BYTES / 2);
        let expected = format!("{half}\n[... 5000 bytes omitted ...]\n{half}");
        // Not `assert_eq!`: a difference would print megabytes
        assert!(captured == expected.as_bytes());
        assert!(written == fixture);
    }

    mod captured_output {
        use pretty_assertions::assert_eq;

        use super::super::CapturedOutput;

        fn run(limit: usize, chunks: &[&[u8]]) -> String {
            let mut output = CapturedOutput::new(limit);
            for chunk in chunks {
                output.push(chunk);
            }
            String::from_utf8(output.into_bytes()).unwrap()
        }

        #[test]
        fn output_up_to_the_limit_is_unchanged() {
            let actual = run(8, &[b"abc", b"defgh"]);
            let expected = "abcdefgh";
            assert_eq!(actual, expected);
        }

        #[test]
        fn start_and_end_are_kept_above_the_limit() {
            let actual = run(8, &[b"abc", b"defghi", b"jkl"]);
            let expected = "abcd\n[... 4 bytes omitted ...]\nijkl";
            assert_eq!(actual, expected);
        }

        #[test]
        fn chunk_larger_than_the_limit_is_shortened() {
            let actual = run(4, &[b"abcdefghij"]);
            let expected = "ab\n[... 6 bytes omitted ...]\nij";
            assert_eq!(actual, expected);
        }

        #[test]
        fn characters_cut_in_half_are_left_out() {
            // "é" has two bytes, so both halves of three bytes cut one
            let actual = run(6, &["ééééé".as_bytes()]);
            let expected = "é\n[... 6 bytes omitted ...]\né";
            assert_eq!(actual, expected);
        }
    }

    mod write_lossy_utf8 {
        use pretty_assertions::assert_eq;

        use super::super::write_lossy_utf8;

        fn run(buf: &[u8]) -> (Vec<u8>, Vec<u8>) {
            let mut out = Vec::<u8>::new();
            let pending = write_lossy_utf8(&mut out, buf).unwrap();
            (out, pending)
        }

        #[test]
        fn valid_ascii_passes_through() {
            let (out, pending) = run(b"hello");
            assert_eq!(out, b"hello");
            assert!(pending.is_empty());
        }

        #[test]
        fn valid_multibyte_passes_through() {
            // "héllo ✓" — mixed 2-byte and 3-byte codepoints.
            let input = "héllo ✓".as_bytes();
            let (out, pending) = run(input);
            assert_eq!(out, input);
            assert!(pending.is_empty());
        }

        #[test]
        fn incomplete_trailing_codepoint_is_buffered() {
            // "é" is 0xC3 0xA9 — leading byte alone must be held back.
            let (out, pending) = run(&[b'a', 0xC3]);
            assert_eq!(out, b"a");
            assert_eq!(pending, vec![0xC3]);
        }

        #[test]
        fn multibyte_split_across_two_chunks_emits_once_whole() {
            let mut out = Vec::<u8>::new();
            let pending = write_lossy_utf8(&mut out, &[b'a', 0xC3]).unwrap();
            assert_eq!(pending, vec![0xC3]);
            assert_eq!(out, b"a");

            let mut working = pending;
            working.push(0xA9);
            let pending = write_lossy_utf8(&mut out, &working).unwrap();
            assert!(pending.is_empty());
            assert_eq!(out, "aé".as_bytes());
        }

        #[test]
        fn invalid_byte_in_middle_becomes_replacement() {
            let (out, pending) = run(&[b'a', 0xFF, b'b']);
            assert_eq!(out, "a\u{FFFD}b".as_bytes());
            assert!(pending.is_empty());
        }

        #[test]
        fn lone_continuation_byte_becomes_replacement() {
            let (out, pending) = run(&[b'a', 0x80, b'b']);
            assert_eq!(out, "a\u{FFFD}b".as_bytes());
            assert!(pending.is_empty());
        }

        #[test]
        fn windows_1252_smart_quote_becomes_replacement() {
            // Regression: 0x91/0x92 land as bare continuation bytes and broke
            // console stdio on Windows before this fix.
            let (out, pending) = run(b"quote: \x91hi\x92");
            assert_eq!(out, "quote: \u{FFFD}hi\u{FFFD}".as_bytes());
            assert!(pending.is_empty());
        }
    }

    #[cfg(unix)]
    async fn run_with_input(
        command: impl ToString,
        input: String,
        timeout: Duration,
    ) -> anyhow::Result<CommandOutput> {
        ForgeCommandExecutorService::new(test_env(), test_printer())
            .execute_command_with_input(command.to_string(), PathBuf::from("."), input, timeout)
            .await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_with_input_gets_input_and_exit_code() {
        let fixture = "cat; echo problem >&2; exit 2";

        let actual = run_with_input(fixture, "hello".to_string(), Duration::from_secs(20))
            .await
            .unwrap();

        let expected = CommandOutput {
            command: fixture.to_string(),
            stdout: "hello".to_string(),
            stderr: "problem\n".to_string(),
            exit_code: Some(2),
        };
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_with_input_may_ignore_the_input() {
        // More than fits into the buffer of a pipe
        let fixture = "x".repeat(1024 * 1024);

        let actual = run_with_input("echo done", fixture, Duration::from_secs(20))
            .await
            .unwrap();

        let expected = CommandOutput {
            command: "echo done".to_string(),
            stdout: "done\n".to_string(),
            stderr: String::new(),
            exit_code: Some(0),
        };
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_with_input_kills_children_after_timeout() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_file = fixture.path().join("pid");

        let actual = run_with_input(
            command_with_child(&pid_file),
            String::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap_err()
        .to_string();

        assert_eq!(actual, "timed out after 1 seconds");
        assert!(ends(child_pid(&pid_file).await).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_command_with_input_kills_children_when_dropped() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_file = fixture.path().join("pid");
        let command = command_with_child(&pid_file);
        let task = tokio::spawn(async move {
            run_with_input(command, String::new(), Duration::from_secs(60)).await
        });
        let pid = child_pid(&pid_file).await;

        task.abort();

        assert!(ends(pid).await);
    }

    /// Runs a command without a terminal and returns its output and all pieces.
    /// Ends only when the sender was dropped.
    #[cfg(unix)]
    async fn run_detached(command: impl ToString) -> (CommandOutput, Vec<String>) {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let run =
            fixture.execute_command_detached(command.to_string(), PathBuf::from("."), None, sender);
        let receive = async {
            let mut pieces = Vec::new();
            while let Some(piece) = receiver.recv().await {
                pieces.push(piece);
            }
            pieces
        };
        let (output, pieces) = tokio::join!(run, receive);
        (output.unwrap(), pieces)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_has_no_terminal() {
        if is_in_terminal() {
            assert!(std::fs::File::open("/dev/tty").is_ok());
            let fixture = "(: < /dev/tty) 2> /dev/null && echo terminal || echo none";
            let actual = run_detached(fixture).await.0.stdout;
            let expected = "none\n";
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("executor::tests::test_detached_command_has_no_terminal").unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_has_no_input() {
        let fixture = "wc -c | tr -d ' '";

        let actual = run_detached(fixture).await.0.stdout;

        let expected = "0\n";
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_returns_the_same_as_a_normal_one() {
        let fixture = r"printf 'out\377\303'; echo problem >&2; exit 3";

        let (actual, pieces) = run_detached(fixture).await;

        let expected = CommandOutput {
            command: fixture.to_string(),
            stdout: "out\u{FFFD}\u{FFFD}".to_string(),
            stderr: "problem\n".to_string(),
            exit_code: Some(3),
        };
        assert_eq!(actual, expected);
        let normal = ForgeCommandExecutorService::new(test_env(), test_printer())
            .execute_command(
                fixture.to_string(),
                PathBuf::from("."),
                OutputDisplay::Silent,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(normal, expected);
        // Both streams are read at the same time, so their order can differ
        let (stderr, stdout): (Vec<_>, Vec<_>) =
            pieces.into_iter().partition(|piece| piece == "problem\n");
        assert_eq!(
            (stdout.concat(), stderr.concat()),
            (expected.stdout, expected.stderr)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_sends_output_while_it_runs() {
        let fixture = tempfile::tempdir().unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let dir = fixture.path().to_path_buf();
        let task = tokio::spawn(async move {
            ForgeCommandExecutorService::new(test_env(), test_printer())
                .execute_command_detached(
                    "echo first; until [ -e go ]; do sleep 0.05; done; echo second".to_string(),
                    dir,
                    None,
                    sender,
                )
                .await
        });

        // The command waits for the file, so the first piece must arrive before
        let first = receiver.recv().await;
        std::fs::write(fixture.path().join("go"), "").unwrap();
        let actual = [first, receiver.recv().await, receiver.recv().await];

        let expected = [
            Some("first\n".to_string()),
            Some("second\n".to_string()),
            None,
        ];
        assert_eq!(actual, expected);
        assert_eq!(task.await.unwrap().unwrap().stdout, "first\nsecond\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_sends_split_characters_whole() {
        let fixture = r"printf 'a\303'; sleep 0.3; printf '\251b'";

        let (_, actual) = run_detached(fixture).await;

        let expected = vec!["a".to_string(), "éb".to_string()];
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_does_not_need_a_receiver() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        drop(receiver);

        let actual = fixture
            .execute_command_detached(
                "head -c 300000 /dev/zero | tr '\\0' x".to_string(),
                PathBuf::from("."),
                None,
                sender,
            )
            .await
            .unwrap();

        let expected = (300_000, Some(0));
        assert_eq!((actual.stdout.len(), actual.exit_code), expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_loses_nothing_with_a_slow_receiver() {
        let fixture = ForgeCommandExecutorService::new(test_env(), test_printer());
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let run = fixture.execute_command_detached(
            "head -c 30000 /dev/zero | tr '\\0' x".to_string(),
            PathBuf::from("."),
            None,
            sender,
        );
        // The command has ended long before all of its output is received
        let receive = async {
            let mut length = 0;
            while let Some(piece) = receiver.recv().await {
                length += piece.len();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            length
        };

        let (output, received) = tokio::join!(run, receive);

        let actual = (output.unwrap().stdout.len(), received);
        let expected = (30_000, 30_000);
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_detached_command_kills_children_when_dropped() {
        let fixture = tempfile::tempdir().unwrap();
        let pid_file = fixture.path().join("pid");
        let task = tokio::spawn(run_detached(command_with_child(&pid_file)));
        let pid = child_pid(&pid_file).await;

        task.abort();

        assert!(ends(pid).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_background_process_survives_a_detached_command() {
        let fixture = "sleep 30 & echo $!";
        let start = std::time::Instant::now();

        let (output, _) = run_detached(fixture).await;

        let elapsed = start.elapsed();
        let pid = nix::unistd::Pid::from_raw(output.stdout.trim().parse().unwrap());
        let actual = is_running(pid);
        let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
        assert!(actual);
        assert!(elapsed.as_secs() < 5, "took {elapsed:?}");
    }
}
