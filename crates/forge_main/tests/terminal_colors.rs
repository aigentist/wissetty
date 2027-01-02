//! Runs the real binary in a pseudo terminal with a light background, with a
//! scripted provider on this machine, to check the colors of the code in an
//! answer and the text that the user types meanwhile.
#![cfg(unix)]

// These tests do not look at all parts of a request
#[allow(dead_code)]
mod scripted_provider;

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use nix::libc;
use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use tempfile::TempDir;

const TIME_LIMIT: Duration = Duration::from_secs(30);
/// Ends each group of queries, and every terminal answers it
const ATTRIBUTES_QUERY: &str = "\x1b[c";
const ATTRIBUTES: &str = "\x1b[?62;c";
const CURSOR_QUERY: &str = "\x1b[6n";
/// Queries for the colors of the text and the background, and their answers
const COLORS: [(&str, &str); 2] = [
    ("\x1b]10;?", "\x1b]10;rgb:0000/0000/0000\x1b\\"),
    ("\x1b]11;?", "\x1b]11;rgb:ffff/ffff/ffff\x1b\\"),
];
/// Text in the empty line for the next prompt
const FOLLOW_UP_HINT: &str = "ESC - end";
const CODE: &str = "sample";
const ANSWER: Reply = Reply::Text("```\nsample\n```\n");
/// Ends the output of the program
const END: &str = "<end of the output>";

#[derive(Debug, PartialEq)]
enum Color {
    Dark,
    Light,
}

/// What is left when the program has ended
#[derive(Debug, PartialEq)]
struct End {
    /// Theme of the code in each answer
    colors: Vec<Color>,
    /// What the next program in the terminal reads
    typed: String,
}

impl End {
    fn new<const N: usize>(colors: [Color; N], typed: &str) -> Self {
        Self { colors: colors.into(), typed: typed.to_string() }
    }
}

struct Program {
    child: Box<dyn Child + Send + Sync>,
    output: Arc<Mutex<Vec<u8>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    tty: File,
    provider: Provider,
    _master: Box<dyn MasterPty + Send>,
    _home: TempDir,
}

impl Program {
    /// Starts the program in a terminal where a text is already typed
    fn start(typed_ahead: &str, arguments: &[&str]) -> anyhow::Result<Self> {
        let provider = Provider::start()?;
        *provider.script.lock().unwrap() = vec![ANSWER, ANSWER];
        let home = tempfile::tempdir()?;
        write_config(home.path(), &provider.url)?;

        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_wissetty"));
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
        // Keeps the typed text after the end of the program
        let tty = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(pair.master.tty_name().expect("The terminal has a name"))?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        writer.lock().unwrap().write_all(typed_ahead.as_bytes())?;
        let output = Arc::default();
        show(
            pair.master.try_clone_reader()?,
            writer.clone(),
            Arc::clone(&output),
        );
        Ok(Self {
            child: pair.slave.spawn_command(command)?,
            output,
            writer,
            tty,
            provider,
            _master: pair.master,
            _home: home,
        })
    }

    fn wait_until(&self, is_reached: impl Fn(&[u8]) -> bool) {
        let start = Instant::now();
        loop {
            let output = self.output.lock().unwrap();
            if is_reached(&output) {
                return;
            }
            assert!(
                start.elapsed() < TIME_LIMIT,
                "Waited in {:?}",
                output.as_bstr()
            );
            drop(output);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn write(&self, text: &str) {
        self.writer
            .lock()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    /// Types a text while the program waits for the answer
    fn write_during_the_turn(&self, text: &str) {
        let script = self.provider.script.clone();
        let _delay = script.lock().unwrap();
        self.wait_until(|_| !self.provider.take_requests().is_empty());
        self.write(text);
        // The terminal has the text when it shows it
        self.wait_until(|output| output.contains_str(text.trim_end()));
    }

    /// Waits for the end of the program
    fn end(mut self) -> End {
        let start = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            if start.elapsed() > TIME_LIMIT {
                self.child.kill().unwrap();
                panic!("No end: {:?}", self.output.lock().unwrap().as_bstr());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.tty.write_all(END.as_bytes()).unwrap();
        self.wait_until(|output| output.contains_str(END));

        // Otherwise a line without Enter cannot be read
        let mut mode = tcgetattr(&self.tty).unwrap();
        mode.local_flags.remove(LocalFlags::ICANON);
        tcsetattr(&self.tty, SetArg::TCSANOW, &mode).unwrap();
        let mut typed = [0; 100];
        let length = self.tty.read(&mut typed).unwrap_or_default();

        End {
            colors: code_colors(&self.output.lock().unwrap().to_str_lossy()),
            typed: typed[..length].to_str_lossy().into_owned(),
        }
    }
}

/// Collects the output and answers its queries on another thread
fn show(
    mut reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Arc<Mutex<Vec<u8>>>,
) {
    std::thread::spawn(move || {
        let mut position = 0;
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = reader.read(&mut buffer) {
            let mut output = output.lock().unwrap();
            output.extend(&buffer[..length]);
            while let Some((end, answer)) = [
                COLORS[0],
                COLORS[1],
                (ATTRIBUTES_QUERY, ATTRIBUTES),
                (CURSOR_QUERY, "\x1b[1;1R"),
            ]
            .into_iter()
            .filter_map(|(query, answer)| {
                Some((output[position..].find(query)? + query.len(), answer))
            })
            .min()
            {
                position += end;
                writer.lock().unwrap().write_all(answer.as_bytes()).unwrap();
            }
        }
    });
}

/// Returns the theme of each code block by the color of its text
fn code_colors(output: &str) -> Vec<Color> {
    output
        .split("\x1b[38;2;")
        .filter_map(|part| part.split_once('m'))
        .filter(|(_, text)| text.starts_with(CODE))
        .map(|(color, _)| match color {
            "192;197;206" => Color::Dark,
            "50;50;50" => Color::Light,
            _ => panic!("Unknown color {color}"),
        })
        .collect()
}

fn write_config(home: &Path, url: &str) -> anyhow::Result<()> {
    std::fs::write(
        home.join(".wissetty.toml"),
        format!(
            r#"
follow_up = true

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
fn test_nothing_typed() {
    let fixture = Program::start("", &["-p", "Hi"]).unwrap();
    let actual = fixture.end();
    let expected = End::new([Color::Light], "");
    assert_eq!(actual, expected);
}

#[test]
fn test_text_typed_during_the_turn() {
    let fixture = Program::start("", &["-p", "Hi"]).unwrap();
    fixture.write_during_the_turn("next");
    let actual = fixture.end();
    let expected = End::new([Color::Light], "next");
    assert_eq!(actual, expected);
}

#[test]
fn test_line_typed_during_the_turn() {
    let fixture = Program::start("", &["-p", "Hi"]).unwrap();
    fixture.write_during_the_turn("next\r");
    let actual = fixture.end();
    let expected = End::new([Color::Light], "next\n");
    assert_eq!(actual, expected);
}

#[test]
fn test_text_typed_before_the_start() {
    let fixture = Program::start("next", &["-p", "Hi"]).unwrap();
    let actual = fixture.end();
    let expected = End::new([Color::Dark], "next");
    assert_eq!(actual, expected);
}

#[test]
fn test_colors_after_the_typed_text_is_gone() {
    let fixture = Program::start("next", &["-p", "Hi", "--follow-up"]).unwrap();
    fixture.wait_until(|output| output.contains_str(FOLLOW_UP_HINT));
    fixture.write("again\r");
    fixture.wait_until(|output| {
        output
            .rsplit_once_str(CODE)
            .is_some_and(|(_, rest)| rest.contains_str(FOLLOW_UP_HINT))
            && code_colors(&output.to_str_lossy()).len() == 2
    });
    fixture.write("\x1b");
    let actual = fixture.end();
    let expected = End::new([Color::Dark, Color::Light], "");
    assert_eq!(actual, expected);
}
