//! Runs the real binary in a pseudo terminal that answers its queries like
//! Kitty, tmux or another terminal, with a scripted provider on this machine,
//! to check which images are sent to the terminal.
#![cfg(unix)]

// These tests do not look at the requests
#[allow(dead_code)]
mod scripted_provider;

use std::io::{Cursor, ErrorKind, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use bstr::ByteSlice;
use derive_setters::Setters;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::json;

const KITTY: &str = "kitty(0.32.2)";
/// Asks for the name of the terminal
const NAME_QUERY: &str = "\x1b[>q";
/// Asks for the device attributes, which also end the answer to another query
const ATTRIBUTES_QUERY: &str = "\x1b[c";
const GRAPHICS_QUERY: &str = "\x1b_Gi=31,";
/// Part of the first sequence of each picture
const PICTURE: &str = "_Ga=T,U=1,";

/// A turn with an attached image, a tool that reads an image, and an answer
/// with a local and a remote image
#[derive(Setters)]
#[setters(into)]
struct Fixture {
    /// Name that the terminal reports
    terminal: &'static str,
    /// Value of `allow-passthrough` and the terminal around tmux
    tmux: &'static str,
    setting: bool,
    /// Whether the output of the program goes through a pipe
    is_piped: bool,
}

impl Default for Fixture {
    fn default() -> Self {
        Self { terminal: KITTY, tmux: "", setting: true, is_piped: false }
    }
}

/// What the terminal got
#[derive(Debug, PartialEq)]
struct Shown {
    /// Whether the program asked for the name of the terminal
    is_asked: bool,
    /// Widths of the pictures in cells, in their order
    pictures: Vec<usize>,
    /// Whether there is any graphics sequence
    has_graphics: bool,
    /// Line of the answer
    answer: String,
}

impl Fixture {
    fn run(self) -> anyhow::Result<Shown> {
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        let work = home.join("work");
        std::fs::create_dir_all(&work)?;
        // Without the size of a cell it has 10 by 20 pixels
        for (name, columns) in [("attached", 3), ("read", 4), ("local image", 5)] {
            write_image(&work.join(format!("{name}.png")), columns * 10)?;
        }
        write_config(&home, &provider.url, self.setting)?;
        let tmux = home.join("tmux");
        std::fs::write(&tmux, format!("#!/bin/sh\nprintf '{}'\n", self.tmux))?;
        std::fs::set_permissions(&tmux, PermissionsExt::from_mode(0o755))?;

        let remote = TcpListener::bind("127.0.0.1:0")?;
        remote.set_nonblocking(true)?;
        let url = format!("http://{}/Remote_1.png", remote.local_addr()?);
        let answer = format!("![local](local%20image.png) and ![remote]({url})");
        *provider.script.lock().unwrap() = vec![
            Reply::Calls(vec![(
                "read",
                json!({ "file_path": work.join("read.png") }),
            )]),
            // The script needs text that lives as long as the program
            Reply::Text(answer.leak()),
        ];

        let script = if self.is_piped {
            "\"$0\" -p \"$1\" | cat"
        } else {
            "exec \"$0\" -p \"$1\""
        };
        let mut command = CommandBuilder::new("sh");
        command.args(["-c", script, env!("CARGO_BIN_EXE_wissetty")]);
        command.arg("Look at @[attached.png]");
        command.cwd(&work);
        command.env_clear();
        let path = std::env::var("PATH")?;
        command.env("PATH", format!("{}:{path}", home.display()));
        command.env("HOME", &home);
        command.env("WISSETTY_CONFIG", &home);
        command.env("TERM", "xterm-256color");
        command.env("LANG", "C.UTF-8");
        command.env("TMUX_PANE", "%0");
        let output = run_in_terminal(command, self.terminal)?;

        let request = remote.accept().map_err(|error| error.kind());
        assert_eq!(request.err(), Some(ErrorKind::WouldBlock));
        Ok(Shown::new(&output, &url))
    }
}

impl Shown {
    fn new(output: &str, url: &str) -> Self {
        let pictures = output
            .split(PICTURE)
            .skip(1)
            .filter_map(|rest| rest.split_once(",c=")?.1.split(',').next()?.parse().ok())
            .collect();
        let text = strip_ansi_escapes::strip_str(output);
        Self {
            is_asked: output.contains(NAME_QUERY),
            pictures,
            has_graphics: output.contains("\x1b_G"),
            // The status line was on the same line before the answer
            answer: text
                .lines()
                .find_map(|line| line.find("[🖼 local").map(|start| &line[start..]))
                .unwrap_or_default()
                .trim()
                .replace(url, "URL"),
        }
    }
}

fn write_image(path: &Path, width: u32) -> anyhow::Result<()> {
    let mut content = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(width, 20).write_to(&mut content, image::ImageFormat::Png)?;
    let mut content = content.into_inner();
    // Screenshots are often larger than the limit for the tool `read`. Decoders
    // ignore what follows the image.
    if path.ends_with("attached.png") {
        content.resize(300 * 1024, 0);
    }
    Ok(std::fs::write(path, content)?)
}

fn write_config(home: &Path, url: &str, setting: bool) -> anyhow::Result<()> {
    std::fs::write(
        home.join(".wissetty.toml"),
        format!(
            r#"
inline_images = {setting}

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
models = [{{ id = "scripted", context_length = 200000, tools_supported = true, input_modalities = ["text", "image"] }}]
response_type = "OpenAI"
"#
        ),
    )?;
    Ok(std::fs::write(
        home.join(".credentials.json"),
        r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
    )?)
}

/// Returns the output of the command in a terminal with this name
fn run_in_terminal(command: CommandBuilder, name: &str) -> anyhow::Result<String> {
    let size = PtySize { rows: 40, cols: 120, ..Default::default() };
    let pair = native_pty_system().openpty(size)?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);

    let mut output = Vec::new();
    let mut answered = 0;
    let mut buffer = [0; 4096];
    // Linux reports an error when the program has closed the terminal
    while let Ok(length @ 1..) = reader.read(&mut buffer) {
        output.extend(&buffer[..length]);
        let text = output.to_str_lossy().into_owned();
        // All answers wait for the device attributes, which come last
        for query in text.split_inclusive(ATTRIBUTES_QUERY).skip(answered) {
            if !query.ends_with(ATTRIBUTES_QUERY) {
                break;
            }
            answered += 1;
            if query.contains(NAME_QUERY) {
                write!(writer, "\x1bP>|{name}\x1b\\")?;
            }
            if query.contains(GRAPHICS_QUERY) {
                write!(writer, "\x1b_Gi=31;OK\x1b\\")?;
            }
            write!(writer, "\x1b[?62;c")?;
            writer.flush()?;
        }
    }
    let status = child.wait()?;
    let output = String::from_utf8(output)?;
    anyhow::ensure!(status.success(), "The program failed: {output}");
    Ok(output)
}

/// The three local images, and the remote one as its URL
fn pictures() -> Shown {
    Shown {
        is_asked: true,
        pictures: vec![3, 4, 5],
        has_graphics: true,
        answer: "[🖼 local] and [🖼 remote] (URL)".to_string(),
    }
}

/// Only the text
fn placeholders() -> Shown {
    Shown { pictures: vec![], has_graphics: false, ..pictures() }
}

#[test]
fn test_kitty_shows_all_local_images() {
    let actual = Fixture::default().run().unwrap();
    let expected = pictures();
    assert_eq!(actual, expected);
}

#[test]
fn test_tmux_with_passthrough_shows_all_local_images() {
    let fixture = Fixture::default()
        .terminal("tmux 3.4")
        .tmux("on\\nghostty 1.2.0\\n");
    let actual = fixture.run().unwrap();
    // The escape character of each sequence is doubled for tmux
    let expected = pictures();
    assert_eq!(actual, expected);
}

#[test]
fn test_tmux_without_passthrough_shows_placeholders() {
    let fixture = Fixture::default()
        .terminal("tmux 3.4")
        .tmux("off\\nkitty(0.32.2)\\n");
    let actual = fixture.run().unwrap();
    let expected = placeholders();
    assert_eq!(actual, expected);
}

#[test]
fn test_unknown_terminal_shows_placeholders() {
    let actual = Fixture::default().terminal("XTerm(390)").run().unwrap();
    let expected = placeholders();
    assert_eq!(actual, expected);
}

#[test]
fn test_output_to_a_pipe_has_no_queries_and_pictures() {
    let actual = Fixture::default().is_piped(true).run().unwrap();
    let expected = Shown { is_asked: false, ..placeholders() };
    assert_eq!(actual, expected);
}

/// The shell plugins read a suggested command this way
#[test]
fn test_captured_output_keeps_the_animation() {
    let fixture = Provider::start().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), &fixture.url, false).unwrap();
    let mut command = CommandBuilder::new("sh");
    command.args(["-c", "text=$(\"$0\" suggest files); echo \"<$text>\""]);
    command.arg(env!("CARGO_BIN_EXE_wissetty"));
    command.cwd(home.path());
    command.env_clear();
    command.env("PATH", std::env::var("PATH").unwrap());
    command.env("HOME", home.path());
    command.env("WISSETTY_CONFIG", home.path());
    command.env("TERM", "xterm-256color");

    let output = run_in_terminal(command, KITTY).unwrap();

    let actual = (output.contains("Generating"), output.rsplit('\r').nth(1));
    let expected = (true, Some("\u{1b}[J<ls>"));
    assert_eq!(actual, expected);
}

#[test]
fn test_nothing_changes_without_the_setting() {
    let actual = Fixture::default().setting(false).run().unwrap();
    let expected = Shown {
        is_asked: false,
        answer: "[🖼 local] and [🖼 remote]".to_string(),
        ..placeholders()
    };
    assert_eq!(actual, expected);
}
