//! Runs the real binary in a pseudo terminal that shows the status of programs
//! or not, with a scripted provider on this machine, to check which reports it
//! gets.
#![cfg(unix)]

// These tests do not look at the requests
#[allow(dead_code)]
mod scripted_provider;

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use derive_setters::Setters;
use nix::libc;
use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::json;
use tempfile::TempDir;

const TIME_LIMIT: Duration = Duration::from_secs(30);
const QUERY: &str = "\x1b]7501;?\x1b\\";
const ATTRIBUTES_QUERY: &str = "\x1b[c";
const CURSOR_QUERY: &str = "\x1b[6n";
/// Prompt of the interactive mode
const CHEVRON: &str = "\u{f013e}";
/// Text in the empty line for the next prompt
const FOLLOW_UP_HINT: &str = "ESC - end";
/// Arguments that fail before the turn. Nothing reads typed text then: the
/// query for the colors of an answer would.
const FAILING: [&str; 4] = ["-p", "Hi", "--conversation", "missing.json"];
/// Ends the output of the program
const END: &str = "<end of the output>";

#[derive(Setters)]
#[setters(into)]
struct Fixture {
    /// Lines for the start of the configuration file
    settings: &'static str,
    script: Vec<Reply>,
    /// What the terminal sends for the query and the device attributes
    answer: &'static str,
    /// Typed before the program starts
    typed_ahead: &'static str,
    /// Whether the output of the program goes through a pipe
    is_piped: bool,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            settings: "",
            script: vec![Reply::Text("Hello")],
            answer: "\x1b]7501;?:states=working,done\x1b\\\x1b[?62;c",
            typed_ahead: "",
            is_piped: false,
        }
    }
}

/// What is left when the program has ended
#[derive(Debug, PartialEq, Setters)]
#[setters(into)]
struct End {
    is_asked: bool,
    reports: Vec<String>,
    /// Nothing if a signal has ended the program
    exit_code: Option<u32>,
    has_echo: bool,
    /// What the next program in the terminal reads
    typed: String,
}

impl End {
    fn new<const N: usize>(reports: [&str; N]) -> Self {
        Self {
            is_asked: true,
            reports: reports.map(str::to_string).to_vec(),
            exit_code: Some(0),
            has_echo: true,
            typed: String::new(),
        }
    }
}

struct Program {
    child: Box<dyn Child + Send + Sync>,
    output: Arc<Mutex<Vec<u8>>>,
    /// End of the last text that `wait_for` has found
    position: usize,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    tty: File,
    provider: Provider,
    _master: Box<dyn MasterPty + Send>,
    _home: TempDir,
}

impl Fixture {
    fn start<const N: usize>(self, arguments: [&str; N]) -> anyhow::Result<Program> {
        let provider = Provider::start()?;
        *provider.script.lock().unwrap() = self.script;
        let home = tempfile::tempdir()?;
        write_config(home.path(), &provider.url, self.settings)?;

        let script = if self.is_piped {
            "\"$0\" \"$@\" | cat"
        } else {
            "exec \"$0\" \"$@\""
        };
        let mut command = CommandBuilder::new("sh");
        command.args(["-c", script, env!("CARGO_BIN_EXE_wissetty")]);
        command.args(arguments);
        command.cwd(home.path());
        command.env_clear();
        command.env("PATH", std::env::var("PATH")?);
        command.env("HOME", home.path());
        command.env("WISSETTY_CONFIG", home.path());
        command.env("TERM", "xterm-256color");
        command.env("LANG", "C.UTF-8");

        let size = PtySize { rows: 40, cols: 120, ..Default::default() };
        let pair = native_pty_system().openpty(size)?;
        // Keeps the settings and the typed text after the end of the program
        let tty = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(pair.master.tty_name().expect("The terminal has a name"))?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        writer
            .lock()
            .unwrap()
            .write_all(self.typed_ahead.as_bytes())?;
        let output = Arc::default();
        show(
            pair.master.try_clone_reader()?,
            writer.clone(),
            Arc::clone(&output),
            self.answer,
        );
        Ok(Program {
            child: pair.slave.spawn_command(command)?,
            output,
            position: 0,
            writer,
            tty,
            provider,
            _master: pair.master,
            _home: home,
        })
    }

    /// Runs the program until it ends by itself
    fn run<const N: usize>(self, arguments: [&str; N]) -> End {
        self.start(arguments).unwrap().end()
    }
}

/// Collects the output and answers its queries on another thread
fn show(
    mut reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Arc<Mutex<Vec<u8>>>,
    answer: &'static str,
) {
    std::thread::spawn(move || {
        let mut position = 0;
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = reader.read(&mut buffer) {
            let mut output = output.lock().unwrap();
            output.extend(&buffer[..length]);
            while let Some((end, reply)) = [(ATTRIBUTES_QUERY, answer), (CURSOR_QUERY, "\x1b[1;1R")]
                .into_iter()
                .filter_map(|(query, reply)| {
                    Some((output[position..].find(query)? + query.len(), reply))
                })
                .min()
            {
                let is_status = output[position..position + end].contains_str(QUERY);
                position += end;
                let reply = if reply == answer && !is_status {
                    "\x1b[?62;c"
                } else {
                    reply
                };
                writer.lock().unwrap().write_all(reply.as_bytes()).unwrap();
            }
        }
    });
}

impl Program {
    /// Waits for a text after the one of the last call
    fn wait_for(&mut self, text: &str) {
        let start = Instant::now();
        loop {
            let output = self.output.lock().unwrap();
            if let Some(index) = output[self.position..].find(text) {
                self.position += index + text.len();
                return;
            }
            assert!(
                start.elapsed() < TIME_LIMIT,
                "Waited for {text:?} in {:?}",
                output.as_bstr()
            );
            drop(output);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_report(&mut self, report: &str) {
        self.wait_for(&format!("\x1b]7501;{report}:app=wissetty\x1b\\"));
    }

    fn write(&self, text: &str) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(text.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    fn terminate(&self) {
        let id = self.child.process_id().unwrap().to_string();
        let status = Command::new("kill").arg(id).status().unwrap();
        assert!(status.success());
    }

    /// Waits for the end of the program
    fn end(mut self) -> End {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > TIME_LIMIT {
                self.child.kill().unwrap();
                panic!("No end: {:?}", self.output.lock().unwrap().as_bstr());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        self.tty.write_all(END.as_bytes()).unwrap();
        self.wait_for(END);

        let mut mode = tcgetattr(&self.tty).unwrap();
        let has_echo = mode
            .local_flags
            .contains(LocalFlags::ECHO | LocalFlags::ICANON);
        // Otherwise a line without Enter cannot be read
        mode.local_flags.remove(LocalFlags::ICANON);
        tcsetattr(&self.tty, SetArg::TCSANOW, &mode).unwrap();
        let mut typed = [0; 100];
        let length = self.tty.read(&mut typed).unwrap_or_default();

        let output = self.output.lock().unwrap().to_str_lossy().into_owned();
        let reports = output
            .split("\x1b]7501;")
            .skip(1)
            .filter_map(|rest| rest.split_once("\x1b\\"))
            .map(|(report, _)| report)
            .filter(|report| *report != "?")
            .map(|report| {
                report
                    .strip_suffix(":app=wissetty")
                    .expect("Every report should name the program")
                    .to_string()
            })
            .collect();
        End {
            is_asked: output.contains(QUERY),
            reports,
            exit_code: status.signal().is_none().then(|| status.exit_code()),
            has_echo,
            typed: typed[..length].to_str_lossy().into_owned(),
        }
    }
}

fn write_config(home: &Path, url: &str, settings: &str) -> anyhow::Result<()> {
    std::fs::write(
        home.join(".wissetty.toml"),
        format!(
            r#"
{settings}

[session]
provider_id = "scripted"
model_id = "scripted"

[retry]
max_attempts = 1

[updates]
auto_update = false

[[providers]]
id = "scripted"
url = "{url}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#
        ),
    )?;
    Ok(std::fs::write(
        home.join(".credentials.json"),
        r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
    )?)
}

#[test]
fn test_successful_turn() {
    let actual = Fixture::default().run(["-p", "Hi"]);
    let expected = End::new(["state=working", "state=done"]);
    assert_eq!(actual, expected);
}

#[test]
fn test_failed_turn() {
    let fixture = Fixture::default().script([Reply::Refuse]);
    let actual = fixture.run(["-p", "Hi"]);
    let expected = End::new(["state=working", "state=error"]).exit_code(1u32);
    assert_eq!(actual, expected);
}

#[test]
fn test_permission_question() {
    let call = json!({ "command": "echo allowed", "description": "Say it" });
    let fixture = Fixture::default()
        .settings("restricted = true")
        .script([Reply::Calls(vec![("shell", call)]), Reply::Text("Hello")]);

    let mut program = fixture.start(["-p", "Hi"]).unwrap();
    program.wait_for_report("state=blocked:kind=permission");
    program.wait_for("Accept and Remember");
    program.write("\r");

    let actual = program.end();
    let expected = End::new([
        "state=working",
        "state=blocked:kind=permission",
        "state=working",
        "state=done",
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn test_question_of_the_agent() {
    let call = json!({ "question": "Which color?", "options": [{ "label": "blue" }] });
    let fixture = Fixture::default()
        .settings("ask_user = true")
        .script([Reply::Calls(vec![("ask_user", call)]), Reply::Text("Hello")]);

    let mut program = fixture.start(["-p", "Hi"]).unwrap();
    program.wait_for_report("state=blocked:kind=question");
    program.wait_for("blue");
    program.write("\r");

    let actual = program.end();
    let expected = End::new([
        "state=working",
        "state=blocked:kind=question",
        "state=working",
        "state=done",
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn test_failure_before_the_turn() {
    let actual = Fixture::default().run(FAILING);
    let expected = End::new(["state=error"]).exit_code(1u32);
    assert_eq!(actual, expected);
}

#[test]
fn test_interruption_of_the_query_after_a_failure() {
    let mut program = Fixture::default().answer("").start(FAILING).unwrap();
    program.wait_for(QUERY);
    program.write("\x03");

    let actual = program.end();
    let expected = End { exit_code: None, ..End::new([]) };
    assert_eq!(actual, expected);
}

#[test]
fn test_interrupted_turn() {
    let mut program = Fixture::default().start(["-p", "Hi"]).unwrap();
    let script = program.provider.script.clone();
    let delay = script.lock().unwrap();
    program.wait_for_report("state=working");
    program.write("\x03");

    let actual = program.end();
    drop(delay);
    let expected = End::new(["state=working", "state=idle"]);
    assert_eq!(actual, expected);
}

#[test]
fn test_terminated_turn() {
    let mut program = Fixture::default().start(["-p", "Hi"]).unwrap();
    let script = program.provider.script.clone();
    let delay = script.lock().unwrap();
    program.wait_for_report("state=working");
    program.terminate();

    let actual = program.end();
    drop(delay);
    let expected = End { exit_code: None, ..End::new(["state=working", "state=idle"]) };
    assert_eq!(actual, expected);
}

#[test]
fn test_termination_during_the_query() {
    let mut program = Fixture::default().answer("").start(["-p", "Hi"]).unwrap();
    program.wait_for(QUERY);
    program.terminate();

    let actual = program.end();
    let expected = End { exit_code: None, ..End::new([]) };
    assert_eq!(actual, expected);
}

/// Returns the interactive mode after two turns
fn interactive_fixture() -> Program {
    let fixture = Fixture::default().script([Reply::Text("First"), Reply::Text("Second")]);
    let mut program = fixture.start([]).unwrap();
    for prompt in ["one\r", "two\r"] {
        program.wait_for(CHEVRON);
        program.write(prompt);
        program.wait_for_report("state=done");
    }
    program.wait_for(CHEVRON);
    program
}

const TWO_TURNS: [&str; 5] = [
    "state=working",
    "state=done",
    "state=working",
    "state=done",
    "state=clear",
];

#[test]
fn test_interactive_mode() {
    let program = interactive_fixture();
    program.write("/exit\r");

    let actual = program.end();
    let expected = End::new(TWO_TURNS);
    assert_eq!(actual, expected);
}

#[test]
fn test_termination_at_the_prompt() {
    let program = interactive_fixture();
    program.terminate();

    let actual = program.end();
    // The editor has its own settings of the terminal
    let expected = End {
        exit_code: None,
        has_echo: actual.has_echo,
        ..End::new(TWO_TURNS)
    };
    assert_eq!(actual, expected);
}

#[test]
fn test_follow_up_mode() {
    let fixture = Fixture::default().settings("follow_up = true");
    let mut program = fixture.start(["-p", "Hi", "--follow-up"]).unwrap();
    program.wait_for_report("state=done");
    program.wait_for(FOLLOW_UP_HINT);
    program.write("\x1b");

    let actual = program.end();
    let expected = End::new(["state=working", "state=done", "state=clear"]);
    assert_eq!(actual, expected);
}

#[test]
fn test_typed_text_stays_in_the_terminal() {
    let actual = Fixture::default().typed_ahead("next command").run(FAILING);
    let expected = End { is_asked: false, ..End::new([]) }
        .exit_code(1u32)
        .typed("next command");
    assert_eq!(actual, expected);
}

#[test]
fn test_text_after_the_answer_stays_in_the_terminal() {
    let fixture = Fixture::default().answer("\x1b]7501;?\x1b\\\x1b[?62;cpasted");
    let actual = fixture.run(FAILING);
    let expected = End::new(["state=error"]).exit_code(1u32).typed("pasted");
    assert_eq!(actual, expected);
}

#[test]
fn test_terminal_without_the_protocol() {
    let actual = Fixture::default().answer("\x1b[?62;c").run(["-p", "Hi"]);
    let expected = End::new([]);
    assert_eq!(actual, expected);
}

#[test]
fn test_output_to_a_pipe() {
    let actual = Fixture::default().is_piped(true).run(["-p", "Hi"]);
    let expected = End { is_asked: false, ..End::new([]) };
    assert_eq!(actual, expected);
}
