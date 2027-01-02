//! Runs the real binary in a pseudo terminal with a scripted provider on this
//! machine, to check when and how it asks for the attention of the user.
#![cfg(unix)]

// These tests do not look at the requests
#[allow(dead_code)]
mod scripted_provider;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use bstr::ByteSlice;
use derive_setters::Setters;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::{Value, json};

const TIME_LIMIT: Duration = Duration::from_secs(30);
/// Longer than the shortest turn whose end is reported. It also covers the
/// start of the program and the second in which it waits for the status
/// protocol, because this terminal does not answer.
const LONG_TURN: Duration = Duration::from_secs(13);
const BELL: &str = "\x07";
const ENTER: &str = "\r";
/// Turns on bracketed paste when a text field opens. Its question is on the
/// screen earlier, above the field.
const TEXT_FIELD: &str = "\x1b[?2004h";

/// A turn that starts with one prompt
#[derive(Setters)]
#[setters(strip_option, into)]
struct Fixture {
    term: &'static str,
    /// Answer of tmux, if the program runs in it
    tmux: Option<&'static str>,
    settings: &'static str,
    /// Answers of the provider
    script: Vec<Reply>,
    /// Texts on the screen and the keys that the user then presses
    keys: Vec<(&'static str, &'static str)>,
    /// Whether the last answer of the provider takes long
    is_long: bool,
    /// Whether the output of the program goes through a pipe
    is_piped: bool,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            term: "xterm-256color",
            tmux: None,
            settings: "",
            script: vec![Reply::Text("Done")],
            keys: vec![],
            is_long: false,
            is_piped: false,
        }
    }
}

impl Fixture {
    /// The agent asks a question and the user takes the first option
    fn question() -> Self {
        Self::default()
            .settings("ask_user = true")
            .script(vec![ask_user(&["SQLite"]), Reply::Text("Done")])
            .keys(vec![("SQLite", ENTER)])
    }

    /// Returns all signals in the output
    fn run(self) -> anyhow::Result<Vec<String>> {
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        let work = home.join("work");
        std::fs::create_dir(&work)?;
        std::fs::write(
            home.join(".wissetty.toml"),
            format!(
                r#"
{}

[session]
provider_id = "scripted"
model_id = "scripted"

[retry]
max_attempts = 1

[updates]
auto_update = false

[[providers]]
id = "scripted"
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
                self.settings, provider.url
            ),
        )?;
        std::fs::write(
            home.join(".credentials.json"),
            r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
        )?;
        let tmux = home.join("tmux");
        let answer = self.tmux.unwrap_or_default();
        std::fs::write(&tmux, format!("#!/bin/sh\nprintf '{answer}'\n"))?;
        std::fs::set_permissions(&tmux, PermissionsExt::from_mode(0o755))?;
        *provider.script.lock().unwrap() = self.script;

        let script = if self.is_piped {
            "\"$0\" -p Go | cat"
        } else {
            "exec \"$0\" -p Go"
        };
        let mut command = CommandBuilder::new("sh");
        command.args(["-c", script, env!("CARGO_BIN_EXE_wissetty")]);
        command.cwd(&work);
        command.env_clear();
        let path = std::env::var("PATH")?;
        command.env("PATH", format!("{}:{path}", home.display()));
        command.env("HOME", &home);
        command.env("WISSETTY_CONFIG", &home);
        command.env("TERM", self.term);
        command.env("LANG", "C.UTF-8");
        if self.tmux.is_some() {
            command.env("TMUX_PANE", "%0");
        }

        let last = self.keys.len();
        if self.is_long && last == 0 {
            delay(&provider);
        }
        let mut terminal = Terminal::start(command)?;
        for (index, (text, keys)) in self.keys.into_iter().enumerate() {
            terminal.wait_for(text)?;
            if self.is_long && index + 1 == last {
                delay(&provider);
            }
            // A signal after the answer would be too late
            let is_expected = !self.is_piped && !self.settings.contains("notifications = false");
            anyhow::ensure!(
                signals(&terminal.output).is_empty() != is_expected,
                "The question has no signal or an unexpected one: {:?}",
                terminal.output
            );
            terminal.writer.write_all(keys.as_bytes())?;
            terminal.writer.flush()?;
        }
        terminal.wait_for_end()?;
        Ok(signals(&terminal.output))
    }
}

/// Lets the next answer of the provider wait
fn delay(provider: &Provider) {
    let script = provider.script.clone();
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let _script = script.lock().unwrap();
        sender.send(()).unwrap();
        std::thread::sleep(LONG_TURN);
    });
    receiver.recv().unwrap();
}

struct Terminal {
    writer: Box<dyn Write + Send>,
    chunks: Receiver<Vec<u8>>,
    bytes: Vec<u8>,
    output: String,
    /// Length of the output that an earlier wait has used
    seen: usize,
}

impl Terminal {
    fn start(command: CommandBuilder) -> anyhow::Result<Self> {
        let size = PtySize { rows: 40, cols: 120, ..Default::default() };
        let pair = native_pty_system().openpty(size)?;
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let mut child = pair.slave.spawn_command(command)?;
        let (sender, chunks) = channel();
        std::thread::spawn(move || {
            let _master = pair.master;
            let mut buffer = [0; 4096];
            // Linux reports an error when the program has closed the terminal
            while let Ok(length @ 1..) = reader.read(&mut buffer) {
                if sender.send(buffer[..length].to_vec()).is_err() {
                    // The test has failed
                    let _ = child.kill();
                }
            }
            let _ = child.wait();
        });
        Ok(Self {
            writer,
            chunks,
            bytes: vec![],
            output: String::new(),
            seen: 0,
        })
    }

    fn receive(&mut self) -> Result<(), std::sync::mpsc::RecvTimeoutError> {
        self.bytes.extend(self.chunks.recv_timeout(TIME_LIMIT)?);
        self.output = self.bytes.to_str_lossy().into_owned();
        Ok(())
    }

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        loop {
            let rest = self.output.get(self.seen..).unwrap_or_default();
            if rest.contains(text) {
                self.seen = self.output.len();
                return Ok(());
            }
            if let Err(error) = self.receive() {
                anyhow::bail!("Waited for {text}: {error}: {:?}", self.output);
            }
        }
    }

    fn wait_for_end(&mut self) -> anyhow::Result<()> {
        loop {
            match self.receive() {
                Ok(()) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(error) => anyhow::bail!("Waited for the end: {error}: {:?}", self.output),
            }
        }
    }
}

/// Returns the notifications and bells in their order, and everything for tmux
fn signals(output: &str) -> Vec<String> {
    let mut signals = vec![];
    let mut rest = output;
    while let Some(start) = rest.find(['\x1b', '\x07']) {
        rest = &rest[start..];
        let length = if rest.starts_with("\x1bPtmux;") {
            // The wrapped sequence has its own end with a doubled escape
            // character
            rest.match_indices("\x1b\\")
                .find(|(index, _)| !rest[..*index].ends_with('\x1b'))
                .map_or(rest.len(), |(index, _)| index + 2)
        } else if rest.starts_with("\x1b]") {
            let bell = rest.find(BELL).map(|index| index + 1);
            let end = rest.find("\x1b\\").map(|index| index + 2);
            bell.into_iter().chain(end).min().unwrap_or(rest.len())
        } else {
            1
        };
        let (sequence, after) = rest.split_at(length);
        let is_signal = ["\x1b]9;", "\x1b]99;", "\x1bPtmux;", BELL]
            .iter()
            .any(|start| sequence.starts_with(start));
        if is_signal {
            signals.push(sequence.to_string());
        }
        rest = after;
    }
    signals
}

fn ask_user(options: &[&str]) -> Reply {
    let options: Vec<Value> = options
        .iter()
        .map(|label| json!({ "label": label }))
        .collect();
    Reply::Calls(vec![(
        "ask_user",
        json!({ "question": "Which database?", "options": options }),
    )])
}

fn shell() -> Reply {
    Reply::Calls(vec![(
        "shell",
        json!({ "command": "echo word", "description": "Prints a word" }),
    )])
}

#[test]
fn test_question_shows_a_notification_in_kitty() {
    let fixture = Fixture::question().term("xterm-kitty");
    let actual = fixture.run().unwrap();
    let expected = vec!["\x1b]99;o=unfocused;Wissetty: waiting for your answer\x1b\\"];
    assert_eq!(actual, expected);
}

#[test]
fn test_question_shows_a_notification_in_ghostty() {
    let fixture = Fixture::question().term("xterm-ghostty");
    let actual = fixture.run().unwrap();
    let expected = vec!["\x1b]9;Wissetty: waiting for your answer\x1b\\"];
    assert_eq!(actual, expected);
}

#[test]
fn test_question_rings_the_bell_in_another_terminal() {
    let actual = Fixture::question().run().unwrap();
    let expected = vec![BELL];
    assert_eq!(actual, expected);
}

#[test]
fn test_question_passes_through_tmux() {
    let fixture = Fixture::question().tmux("on 1 0 1\\nkitty(0.32.2)\\n");
    let actual = fixture.run().unwrap();
    let expected =
        vec!["\x1bPtmux;\x1b\x1b]99;o=unfocused;Wissetty: waiting for your answer\x1b\x1b\\\x1b\\"];
    assert_eq!(actual, expected);
}

/// The name of the terminal around tmux is not enough
#[test]
fn test_question_rings_the_bell_in_tmux_without_passthrough() {
    let fixture = Fixture::question()
        .term("xterm-kitty")
        .tmux("off 1 0 1\\nkitty(0.32.2)\\n");
    let actual = fixture.run().unwrap();
    let expected = vec![BELL];
    assert_eq!(actual, expected);
}

#[test]
fn test_permission_question_has_one_signal() {
    let fixture = Fixture::default()
        .settings("restricted = true")
        .script(vec![shell(), Reply::Text("Done")])
        .keys(vec![("Accept and Remember", ENTER)]);
    let actual = fixture.run().unwrap();
    let expected = vec![BELL];
    assert_eq!(actual, expected);
}

#[test]
fn test_own_answer_after_a_selection_has_no_second_signal() {
    let fixture = Fixture::question().keys(vec![
        ("Type your own answer", "\x1b[B\r"),
        (TEXT_FIELD, "Postgres\r"),
    ]);
    let actual = fixture.run().unwrap();
    let expected = vec![BELL];
    assert_eq!(actual, expected);
}

#[test]
fn test_question_without_options_has_one_signal() {
    let fixture = Fixture::question()
        .script(vec![ask_user(&[]), Reply::Text("Done")])
        .keys(vec![(TEXT_FIELD, "Postgres\r")]);
    let actual = fixture.run().unwrap();
    let expected = vec![BELL];
    assert_eq!(actual, expected);
}

#[test]
fn test_end_of_a_long_turn_has_one_signal() {
    let fixture = Fixture::default().term("xterm-kitty").is_long(true);
    let actual = fixture.run().unwrap();
    let expected = vec!["\x1b]99;o=unfocused;Wissetty: finished\x1b\\"];
    assert_eq!(actual, expected);
}

/// The error of the continued turn also ends the turn before it
#[test]
fn test_failure_of_a_continued_turn_has_one_signal() {
    let fixture = Fixture::default()
        .term("xterm-kitty")
        .settings("max_requests_per_turn = 1")
        .script(vec![shell(), Reply::Refuse])
        .keys(vec![("Do you want to continue anyway?", ENTER)])
        .is_long(true);
    let actual = fixture.run().unwrap();
    let expected = vec![
        "\x1b]99;o=unfocused;Wissetty: waiting for your answer\x1b\\",
        "\x1b]99;o=unfocused;Wissetty: failed\x1b\\",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_end_of_a_short_turn_has_no_signal() {
    let actual = Fixture::default().run().unwrap();
    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_setting_turns_all_signals_off() {
    let fixture = Fixture::question()
        .settings("ask_user = true\nnotifications = false")
        .is_long(true);
    let actual = fixture.run().unwrap();
    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_output_to_a_pipe_has_no_signal() {
    let actual = Fixture::default()
        .is_piped(true)
        .is_long(true)
        .run()
        .unwrap();
    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}
