//! Runs the interactive mode of the real binary in a separate tmux server, with
//! a scripted provider on this machine, to check the clear layout.
//!
//! Every test needs tmux and Bash; without them it is skipped.
#![cfg(unix)]

mod scripted_provider;
#[allow(dead_code)] // Other tests use the rest
mod terminal;

use std::time::Duration;

use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::json;
use terminal::{Mode, Terminal};

fn shell(command: &str) -> Reply {
    Reply::Calls(vec![(
        "shell",
        json!({ "command": command, "description": "Runs" }),
    )])
}

fn task(tasks: &[&str]) -> Reply {
    Reply::Calls(vec![(
        "task",
        json!({ "tasks": tasks, "agent_id": "wissetty" }),
    )])
}

/// Returns the rows from the first call to the answer, with `TIME` instead of
/// the time at the end of a header
fn turn(fixture: &Terminal, options: &[&str]) -> String {
    fixture.wait_for_text("Finished");
    let arguments = [
        &["capture-pane", "-p", "-J", "-S", "-", "-t", "%0"],
        options,
    ]
    .concat();
    let screen = fixture.tmux(&arguments);
    let rows: Vec<_> = screen
        .lines()
        .map(str::trim_end)
        .skip_while(|row| !row.contains("Execute"))
        .take_while(|row| !row.contains("Finished"))
        .map(|row| match row.rsplit_once("  ") {
            Some((start, end)) if end.matches(':').count() == 2 => {
                format!("{} TIME", start.trim_end())
            }
            _ => row.to_string(),
        })
        .collect();
    rows.join("\n")
}

#[test]
fn test_command_of_a_subagent_reads_an_answer() {
    let Some(fixture) = Terminal::new(Mode::Interactive, "tool_layout = true").unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() = vec![
        shell("echo one; echo two >&2; exit 3"),
        task(&["Look around"]),
        shell("printf 'name? '; read -r name; printf \"\\ngot-$name\"; false"),
        Reply::Text("Answer of the subagent"),
        Reply::Text("Answer of main"),
    ];

    fixture.prompt("start");
    fixture.wait_for_text("│ name?");
    fixture.line("sun");
    let actual = turn(&fixture, &[]);

    let expected = r#"● Execute  echo one; echo two >&2; exit 3 TIME
  │ one
  │ two
  ✗ exit code 3

● WISSETTY #1 [Agent] TIME
  │ Look around

  ● Execute  printf 'name? '; read -r name; printf "\ngot-$name"; false TIME
    │ name? sun

    │ got-sun
    ✗ exit code 1

Answer of main"#;
    assert_eq!(actual, expected);
    let requests = json!(fixture.provider.take_requests()).to_string();
    assert!(requests.contains("got-sun"), "{requests}");
    assert!(!requests.contains('│'), "{requests}");
    fixture.check_the_end();
}

#[test]
fn test_agent_view_shows_the_calls_of_a_subagent() {
    let settings = "tool_layout = true\nagent_view = true";
    let Some(fixture) = Terminal::new(Mode::Interactive, settings).unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() = vec![
        shell("echo one"),
        task(&["Look around"]),
        shell("echo hidden; exit 3"),
        shell("while [ ! -e go ]; do sleep 0.1; done"),
        Reply::Text("Answer of the subagent"),
        Reply::Text("Answer of main"),
    ];

    fixture.prompt("start");
    fixture.wait_until("the selected subagent", || {
        fixture.key("Down");
        std::thread::sleep(Duration::from_millis(300));
        fixture.screen().contains("❯ ● WISSETTY #1 · Look around")
    });
    fixture.key("Enter");
    fixture.wait_for_text("while [ ! -e go ]");
    let view = fixture.screen();
    std::fs::write(fixture.dir.path().join("work/go"), "").unwrap();
    let actual = turn(&fixture, &[]);

    assert!(view.contains("● Execute  echo hidden; exit 3"), "{view}");
    assert!(
        view.contains("\n  │ hidden\n  ✗ exit code 3\n\n●"),
        "{view}"
    );
    let expected = "● Execute  echo one TIME
  │ one

● WISSETTY #1 [Agent] TIME
  │ Look around

Answer of main";
    assert_eq!(actual, expected);
}

#[test]
fn test_search_shows_its_hits() {
    let Some(fixture) = Terminal::new(Mode::Interactive, "tool_layout = true").unwrap() else {
        return;
    };
    std::fs::write(
        fixture.dir.path().join("work/a.txt"),
        "one\n  the sun\nsun\n",
    )
    .unwrap();
    let search = json!({ "pattern": "sun", "output_mode": "content", "-n": true });
    *fixture.provider.script.lock().unwrap() = vec![
        shell("echo one"),
        Reply::Calls(vec![("fs_search", search)]),
        Reply::Text("Answer of main"),
    ];

    fixture.prompt("start");
    let actual = turn(&fixture, &[]);

    let expected = "● Execute  echo one TIME
  │ one

● Search  'sun' in . TIME
  │ 2 matches in 1 file
  │ a.txt:2  the sun
  │ a.txt:3  sun

Answer of main";
    assert_eq!(actual, expected);
    let requests = json!(fixture.provider.take_requests()).to_string();
    assert!(requests.contains("a.txt:2:  the sun"), "{requests}");
    assert!(!requests.contains("2 matches"), "{requests}");
}

#[test]
fn test_message_of_the_user_has_its_own_header() {
    let settings = "tool_layout = true\nmessage_while_working = true";
    let Some(fixture) = Terminal::new(Mode::Bash, settings).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.wait_until("the input", || {
        fixture.write(":");
        std::thread::sleep(Duration::from_millis(300));
        fixture.screen().contains("Message to the agent")
    });
    fixture.key("C-u");
    fixture.write("use tabs");
    fixture.key("Enter");
    fixture.wait_for_text("❯ You · Queued  use tabs");
    *script = vec![shell("echo one"), Reply::Text("Answer of main")];
    drop(script);
    let actual = turn(&fixture, &[]);

    let expected = "● Execute  echo one TIME
  │ one

❯ You · Delivered  use tabs TIME

Answer of main";
    assert_eq!(actual, expected);
}

#[test]
fn test_layout_without_colors() {
    let Some(fixture) = Terminal::new(Mode::Bash, "tool_layout = true").unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() =
        vec![shell("echo one; exit 3"), Reply::Text("Answer of main")];

    fixture.line("export NO_COLOR=1");
    fixture.prompt("start");
    let actual = turn(&fixture, &["-e"]);

    let expected = "● Execute  echo one; exit 3 TIME
  │ one
  ✗ exit code 3

Answer of main";
    assert_eq!(actual, expected);
}
