//! Runs the real binary in a pseudo terminal with a scripted provider on this
//! machine, to check which output is marked as one frame.
#![cfg(unix)]

// These tests do not look at the requests
#[allow(dead_code)]
mod scripted_provider;

use std::io::Read;
use std::path::Path;

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::json;

const BEGIN: &str = "\x1b[?2026h";
const END: &str = "\x1b[?2026l";

/// Returns what a terminal with these variables gets during a turn with a tool
/// that takes long enough for the animation, and an answer with styled text
fn run(variables: &[(&str, &str)]) -> anyhow::Result<String> {
    let provider = Provider::start()?;
    let home = tempfile::tempdir()?;
    write_config(home.path(), &provider.url)?;
    *provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![("shell", json!({ "command": "sleep 0.5" }))]),
        Reply::Text("Plain **bold** and `code` end\n\nLast line"),
    ];

    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_wissetty"));
    command.args(["-p", "Go"]);
    command.cwd(home.path());
    command.env_clear();
    command.env("PATH", std::env::var("PATH")?);
    command.env("HOME", home.path());
    command.env("WISSETTY_CONFIG", home.path());
    command.env("LANG", "C.UTF-8");
    for (name, value) in variables {
        command.env(name, value);
    }

    let size = PtySize { rows: 40, cols: 120, ..Default::default() };
    let pair = native_pty_system().openpty(size)?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let mut output = Vec::new();
    let mut buffer = [0; 4096];
    // Linux reports an error when the program has closed the terminal
    while let Ok(length @ 1..) = reader.read(&mut buffer) {
        output.extend(&buffer[..length]);
    }
    let status = child.wait()?;
    let output = String::from_utf8(output)?;
    anyhow::ensure!(status.success(), "The program failed: {output}");
    Ok(output)
}

fn write_config(home: &Path, url: &str) -> anyhow::Result<()> {
    std::fs::write(
        home.join(".wissetty.toml"),
        format!(
            r#"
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
models = [{{ id = "scripted", context_length = 200000, tools_supported = true, input_modalities = ["text"] }}]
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
fn test_kitty_gets_whole_frames() {
    let fixture = [("TERM", "xterm-kitty")];

    let output = run(&fixture).unwrap();

    // Between two begins there is exactly one end
    let mut frames = output.split(BEGIN);
    let before = frames.next().unwrap();
    let actual: Vec<_> = frames
        .clone()
        .filter(|frame| frame.matches(END).count() != 1)
        .collect();
    let expected: Vec<&str> = vec![];
    assert_eq!(actual, expected);
    assert!(!before.contains(END), "{output:?}");

    let text = |frame: &str| strip_ansi_escapes::strip_str(frame.split(END).next().unwrap());
    let has_frame = |part: &str| frames.clone().any(|frame| text(frame).contains(part));
    assert!(has_frame("Ctrl+C to interrupt"), "{output:?}");
    // The styled line is written in several parts
    assert!(has_frame("Plain bold and code end"), "{output:?}");
}

#[test]
fn test_other_terminals_and_tmux_get_no_frames() {
    let fixture: [&[_]; 2] = [
        &[("TERM", "xterm-256color")],
        &[
            ("TERM", "xterm-kitty"),
            ("TMUX", "/tmp/wissetty-test-without-tmux,1,0"),
        ],
    ];

    let actual = fixture.map(|variables| {
        let output = run(variables).unwrap();
        // The animation was there, but no frame
        (
            output.contains("to interrupt"),
            output.contains(BEGIN) || output.contains(END),
        )
    });

    let expected = [(true, false); 2];
    assert_eq!(actual, expected);
}
