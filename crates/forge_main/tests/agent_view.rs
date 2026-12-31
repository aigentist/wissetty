//! Runs the real shell plugins and the interactive mode of the real binary in
//! a separate tmux server, with a scripted provider on this machine, to check
//! the rows and the view of running subagents.
//!
//! Every test needs tmux and the shell; without them it is skipped.
#![cfg(unix)]

mod scripted_provider;
mod terminal;

use std::process::Command;
use std::time::Duration;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::json;
use terminal::{Mode, Terminal};

/// Line about the start
const START: &str = "WISSETTY [Agent] Look around";
const ROW: &str = "WISSETTY · Look around";
/// Part of the last row of the view
const FOOTER: &str = "esc main";
/// Part of the question about a command
const QUESTION: &str = "Accept and Remember";
/// Tells its process, prints a word and waits for the file `go`
const COMMAND: &str = "echo $$ >pid; echo sub-$((40 + 2)); while [ ! -e go ]; do sleep 0.1; done";

fn task() -> Reply {
    Reply::Calls(vec![(
        "task",
        json!({ "tasks": ["Look around"], "agent_id": "wissetty" }),
    )])
}

fn shell() -> Reply {
    shell_with(COMMAND)
}

fn shell_with(command: &str) -> Reply {
    Reply::Calls(vec![(
        "shell",
        json!({ "command": command, "description": "Runs" }),
    )])
}

fn answers() -> [Reply; 2] {
    [
        Reply::Text("Answer of the subagent"),
        Reply::Text("Answer of main"),
    ]
}

impl Terminal {
    /// Selects the only subagent and opens its view
    fn open_view(&self) {
        self.wait_until("the selection", || {
            self.key("Down");
            std::thread::sleep(Duration::from_millis(300));
            self.screen().contains(&format!("❯ ● {ROW}"))
        });
        self.key("Enter");
        self.wait_for_text(FOOTER);
    }

    fn close_view(&self) {
        self.key("Escape");
        self.wait_until("the main screen", || !self.screen().contains(FOOTER));
        self.wait_for_text(ROW);
    }

    fn end_command(&self) {
        std::fs::write(self.dir.path().join("work/go"), "").unwrap();
    }

    fn command_process(&self) -> Pid {
        Pid::from_raw(self.wait_for_file("pid").trim().parse().unwrap())
    }

    /// Everything on the main screen, also above the visible part
    fn history(&self) -> String {
        self.tmux(&["capture-pane", "-p", "-J", "-S", "-", "-t", "%0"])
    }
}

/// A killed process can stay as a zombie until its parent reaps it, which does
/// not count. Signal 0 cannot tell the two apart.
fn is_running(process: Pid) -> bool {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "stat="])
        .output()
        .unwrap();
    assert!(output.status.success(), "ps failed: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().split_once(' '))
        .any(|(pid, state)| pid == process.to_string() && !state.trim_start().starts_with('Z'))
}

fn wait_for_the_end_of(process: Pid) {
    let is_ended = (0..500).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !is_running(process)
    });
    assert!(is_ended, "The command still runs");
}

fn check_view(mode: Mode) {
    let Some(fixture) = Terminal::new(mode, "agent_view = true").unwrap() else {
        return;
    };
    let mut script = vec![task(), shell()];
    script.extend(answers());
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_file("pid");
    fixture.wait_for_text(START);
    fixture.wait_for_text(ROW);
    std::thread::sleep(Duration::from_millis(300));
    let before = fixture.history();

    fixture.open_view();
    fixture.wait_for_text("sub-42");
    fixture.close_view();
    let after = fixture.history();
    // The rows also work a second time
    fixture.open_view();
    fixture.close_view();

    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();
    let at_the_end = fixture.history();

    let actual = [before, after, at_the_end].map(|text| text.contains("sub-42"));
    let expected = [false; 3];
    assert_eq!(actual, expected, "{mode:?}");
}

fn check_question(mode: Mode, is_view_open: bool) {
    let settings = "agent_view = true\nrestricted = true";
    let Some(fixture) = Terminal::new(mode, settings).unwrap() else {
        return;
    };
    let provider = &fixture.provider;
    *provider.script.lock().unwrap() = vec![task()];
    fixture.prompt("start");
    fixture.wait_for_request();
    // The subagent waits for its first answer while the script is locked
    let mut script = provider.script.lock().unwrap();
    if is_view_open {
        fixture.open_view();
    }
    script.push(shell());
    script.extend(answers());
    drop(script);

    fixture.wait_for_text(QUESTION);
    std::thread::sleep(Duration::from_millis(300));
    // The spinner and the view must not draw over the question
    let first = fixture.screen();
    std::thread::sleep(Duration::from_millis(700));
    let second = fixture.screen();
    fixture.key("Enter");
    fixture.wait_for_file("pid");
    fixture.wait_for_text(ROW);
    fixture.open_view();
    fixture.wait_for_text("sub-42");
    fixture.close_view();
    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    assert_eq!(first, second, "{mode:?}");
}

fn check_message(mode: Mode) {
    let settings = "agent_view = true\nmessage_while_working = true";
    let Some(fixture) = Terminal::new(mode, settings).unwrap() else {
        return;
    };
    let mut script = vec![task(), shell()];
    script.extend(answers());
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_file("pid");
    fixture.open_view();
    fixture.key(if mode == Mode::Interactive { "u" } else { ":" });
    fixture.wait_for_text("Message to the agent");
    fixture.key("C-u");
    fixture.write("use tabs");
    fixture.wait_for_text("Message to the agent: use tabs");
    fixture.key("Enter");
    fixture.wait_for_text("Queued");
    // The subagent and its keys go on
    fixture.open_view();
    fixture.close_view();
    fixture.provider.take_requests();
    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    let requests = fixture.provider.take_requests();
    let actual: Vec<_> = requests
        .iter()
        .map(|messages| json!(messages).to_string().contains("use tabs"))
        .collect();
    // Only main gets the message
    let expected = vec![false, true];
    assert_eq!(actual, expected, "{mode:?}");
}

fn check_interrupt(mode: Mode) {
    let Some(fixture) = Terminal::new(mode, "agent_view = true").unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() = vec![task(), shell()];
    fixture.prompt("start");
    let process = fixture.command_process();
    fixture.open_view();
    fixture.key("C-c");

    wait_for_the_end_of(process);
    fixture.wait_until("the main screen", || !fixture.screen().contains(FOOTER));
    fixture.check_the_end();
}

fn check_closed_terminal(mode: Mode) {
    let Some(fixture) = Terminal::new(mode, "agent_view = true").unwrap() else {
        return;
    };
    *fixture.provider.script.lock().unwrap() = vec![task(), shell()];
    fixture.prompt("start");
    let process = fixture.command_process();
    fixture.open_view();
    fixture.tmux(&["kill-server"]);

    wait_for_the_end_of(process);
}

#[test]
fn test_wait_for_the_end_of_accepts_an_unreaped_process() {
    let mut fixture = Command::new("sleep").arg("60").spawn().unwrap();
    let process = Pid::from_raw(fixture.id() as i32);

    let before = is_running(process);
    fixture.kill().unwrap();
    wait_for_the_end_of(process);
    let after = is_running(process);
    fixture.wait().unwrap();

    let actual = (before, after);
    let expected = (true, false);
    assert_eq!(actual, expected);
}

#[test]
fn test_view_in_bash() {
    check_view(Mode::Bash);
}

#[test]
fn test_view_in_zsh() {
    check_view(Mode::Zsh);
}

#[test]
fn test_view_in_the_interactive_mode() {
    check_view(Mode::Interactive);
}

#[test]
fn test_question_closes_the_view_in_zsh() {
    check_question(Mode::Zsh, true);
}

#[test]
fn test_question_closes_the_view_in_the_interactive_mode() {
    check_question(Mode::Interactive, true);
}

#[test]
fn test_question_without_a_view_in_bash() {
    check_question(Mode::Bash, false);
}

#[test]
fn test_question_without_a_view_in_the_interactive_mode() {
    check_question(Mode::Interactive, false);
}

#[test]
fn test_message_from_the_view_in_zsh() {
    check_message(Mode::Zsh);
}

#[test]
fn test_message_from_the_view_in_the_interactive_mode() {
    check_message(Mode::Interactive);
}

#[test]
fn test_interrupt_ends_the_command_in_bash() {
    check_interrupt(Mode::Bash);
}

#[test]
fn test_interrupt_ends_the_command_in_zsh() {
    check_interrupt(Mode::Zsh);
}

#[test]
fn test_interrupt_ends_the_command_in_the_interactive_mode() {
    check_interrupt(Mode::Interactive);
}

#[test]
fn test_nested_subagent_is_below_its_caller() {
    let Some(fixture) = Terminal::new(Mode::Bash, "agent_view = true").unwrap() else {
        return;
    };
    let mut script = vec![task(), task(), shell()];
    script.extend([
        Reply::Text("Answer of the nested subagent"),
        Reply::Text("Answer of the subagent"),
        Reply::Text("Answer of main"),
    ]);
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_file("pid");
    fixture.wait_for_text(&format!("└─ ● {ROW}"));
    let actual: Vec<_> = fixture
        .screen()
        .lines()
        .filter_map(|line| line.split_once(ROW))
        .map(|(start, _)| start.to_string())
        .collect();
    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    let expected = ["  ● ", "  └─ ● "];
    assert_eq!(actual, expected);
}

#[test]
fn test_many_subagents_run_together() {
    let Some(fixture) = Terminal::new(Mode::Bash, "agent_view = true").unwrap() else {
        return;
    };
    let tasks: Vec<_> = (1..=7).map(|number| format!("Part {number}")).collect();
    let mut script = vec![Reply::Calls(vec![(
        "task",
        json!({ "tasks": tasks, "agent_id": "wissetty" }),
    )])];
    let command = "touch started-$$; while [ ! -e go ]; do sleep 0.1; done";
    script.extend(vec![shell_with(command); 7]);
    script.extend(vec![Reply::Text("Answer of a subagent"); 7]);
    script.push(Reply::Text("Answer of main"));
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");

    // Every command waits, so they can only all start in parallel
    let work = fixture.dir.path().join("work");
    fixture.wait_until("all commands", || {
        let files = std::fs::read_dir(&work).unwrap().flatten();
        files
            .filter(|file| file.file_name().as_encoded_bytes().starts_with(b"started-"))
            .count()
            == 7
    });
    fixture.wait_for_text("+2 more");
    fixture.wait_until("a selection", || {
        fixture.key("Down");
        std::thread::sleep(Duration::from_millis(300));
        fixture.screen().contains("❯ ● WISSETTY · Part")
    });
    fixture.key("Enter");
    fixture.wait_for_text(FOOTER);
    fixture.key("Escape");
    fixture.wait_for_text("+2 more");
    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    let history = fixture.history();
    let actual: Vec<_> = tasks
        .iter()
        .map(|task| history.matches(&format!("WISSETTY [Agent] {task}")).count())
        .collect();
    let expected = vec![1; 7];
    assert_eq!(actual, expected);
}

/// The line about the second subagent arrives while the view of the first one
/// is open
fn check_deferred_output(mode: Mode) {
    let Some(fixture) = Terminal::new(mode, "agent_view = true").unwrap() else {
        return;
    };
    let mut script = vec![task(), shell()];
    script.extend(answers());
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_file("pid");
    fixture.open_view();
    fixture.provider.take_requests();
    // Main waits for a second subagent, so the turn does not end by itself
    let mut script = fixture.provider.script.lock().unwrap();
    *script = vec![
        Reply::Text("Answer of the subagent"),
        Reply::Calls(vec![(
            "task",
            json!({ "tasks": ["Look again"], "agent_id": "wissetty" }),
        )]),
        shell_with("echo $$ >second; sleep 60"),
    ];
    drop(script);
    fixture.end_command();
    let second = Pid::from_raw(fixture.wait_for_file("second").trim().parse().unwrap());
    std::thread::sleep(Duration::from_millis(300));
    let is_covered = fixture.screen().contains(FOOTER);
    fixture.key("C-c");
    wait_for_the_end_of(second);
    fixture.check_the_end();

    let actual = (
        is_covered,
        fixture.history().contains("WISSETTY [Agent] Look again"),
    );
    let expected = (true, true);
    assert_eq!(actual, expected, "{mode:?}");
}

#[test]
fn test_interrupt_shows_deferred_output_in_bash() {
    check_deferred_output(Mode::Bash);
}

#[test]
fn test_interrupt_shows_deferred_output_in_the_interactive_mode() {
    check_deferred_output(Mode::Interactive);
}

#[test]
fn test_background_process_goes_on_after_the_turn() {
    let Some(fixture) = Terminal::new(Mode::Bash, "agent_view = true").unwrap() else {
        return;
    };
    let mut script = vec![task(), shell_with("sleep 60 & echo $! >pid")];
    script.extend(answers());
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    let actual = kill(fixture.command_process(), Signal::SIGKILL);
    let expected = Ok(());
    assert_eq!(actual, expected);
}

#[test]
fn test_signal_ends_the_command_and_restores_the_terminal() {
    let Some(fixture) = Terminal::new(Mode::Bash, "agent_view = true").unwrap() else {
        return;
    };
    let command = "echo $PPID >parent; echo $$ >pid; while :; do sleep 0.1; done";
    *fixture.provider.script.lock().unwrap() = vec![task(), shell_with(command)];
    fixture.line("wissetty -p start; echo $? >status");
    let process = fixture.command_process();
    let parent = Pid::from_raw(fixture.wait_for_file("parent").trim().parse().unwrap());
    fixture.open_view();
    kill(parent, Signal::SIGTERM).unwrap();

    wait_for_the_end_of(process);
    let actual = fixture.wait_for_file("status");
    let expected = "143\n";
    assert_eq!(actual, expected);
    fixture.check_the_end();
}

#[test]
fn test_closed_terminal_ends_the_command_in_zsh() {
    check_closed_terminal(Mode::Zsh);
}

#[test]
fn test_closed_terminal_ends_the_command_in_the_interactive_mode() {
    check_closed_terminal(Mode::Interactive);
}

#[test]
fn test_output_stays_on_the_main_screen_without_the_setting() {
    let Some(fixture) = Terminal::new(Mode::Bash, "agent_view = false").unwrap() else {
        return;
    };
    let mut script = vec![task(), shell()];
    script.extend(answers());
    *fixture.provider.script.lock().unwrap() = script;
    fixture.prompt("start");
    fixture.wait_for_text("sub-42");
    let is_row_shown = fixture.screen().contains(ROW);
    fixture.end_command();
    fixture.wait_for_text("Answer of main");
    fixture.check_the_end();

    let actual = is_row_shown;
    let expected = false;
    assert_eq!(actual, expected);
}
