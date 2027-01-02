//! Runs the real shell plugins and the interactive mode of the real binary in
//! a separate tmux server, with a scripted provider on this machine, to check
//! what happens with text that is typed while the agent works.
//!
//! Every test needs tmux and the shell; without them it is skipped.
#![cfg(unix)]

mod scripted_provider;
mod terminal;

use std::time::Duration;

use pretty_assertions::assert_eq;
use scripted_provider::Reply;
use serde_json::{Value, json};
use terminal::{Mode, Terminal};

/// Title of the input for a message
const INPUT: &str = "Message to the agent";

fn text(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

impl Terminal {
    /// Opens the input with the first key and writes the text without Enter
    fn write_message(&self, text: &str) {
        let key = if self.mode == Mode::Interactive {
            &text[..1]
        } else {
            ":"
        };
        // A key that is typed while a command ends goes to the command
        self.wait_until("the input", || {
            self.write(key);
            std::thread::sleep(Duration::from_millis(300));
            self.screen().contains(INPUT)
        });
        // The key can have been typed more than once before the input opened
        self.key("C-u");
        self.write(text);
        self.wait_for_text(&format!("{INPUT}: {text}"));
    }

    fn wait_for_the_end_of_input(&self) {
        self.wait_until("the end of the input", || !self.screen().contains(INPUT));
    }

    fn send_message(&self, text: &str) {
        self.write_message(text);
        self.key("Enter");
        self.wait_for_the_end_of_input();
        self.wait_for_text("Queued");
    }
}

fn terminal(mode: Mode, setting: bool) -> anyhow::Result<Option<Terminal>> {
    Terminal::new(mode, &format!("message_while_working = {setting}"))
}

/// The role and the text of the last messages of a request
fn last(messages: &[Value], count: usize) -> Vec<(&str, &str)> {
    messages
        .iter()
        .skip(messages.len().saturating_sub(count))
        .map(|message| (message["role"].as_str().unwrap(), text(message)))
        .collect()
}

fn check_delivery(mode: Mode) {
    let Some(fixture) = terminal(mode, true).unwrap() else {
        return;
    };
    let provider = &fixture.provider;

    // During the request, before the tool call
    let mut script = provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.send_message("use tabs");
    let command = "echo asking; read -r line </dev/tty; echo \"got $line\"";
    script.push(Reply::Calls(vec![(
        "shell",
        json!({ "command": command, "description": "Asks" }),
    )]));
    drop(script);

    // The command gets what is typed, also a colon
    fixture.wait_for_text("asking");
    std::thread::sleep(Duration::from_millis(300));
    let screen = fixture.screen();
    assert!(!screen.contains("to write a message"), "{screen}");
    let script = provider.script.lock().unwrap();
    fixture.write(":answer");
    fixture.key("Enter");
    let request = fixture.wait_for_request();
    let actual = last(&request, 2);
    assert_eq!(actual[0].0, "tool", "{mode:?}: {actual:?}");
    assert!(actual[0].1.contains("got :answer"), "{mode:?}: {actual:?}");
    assert_eq!(actual[1].0, "user", "{mode:?}: {actual:?}");
    assert!(actual[1].1.contains("use tabs"), "{mode:?}: {actual:?}");

    // During the last answer, with an input that is open when it ends
    fixture.write_message("and add");
    let mut script = script;
    script.push(Reply::Text("Finished the work"));
    drop(script);
    std::thread::sleep(Duration::from_millis(700));
    assert!(provider.take_requests().is_empty(), "{mode:?}");
    assert!(fixture.screen().contains(INPUT), "{mode:?}");
    let mut script = provider.script.lock().unwrap();
    fixture.write(" tests");
    fixture.key("Enter");
    let request = fixture.wait_for_request();
    let actual = last(&request, 2);
    assert_eq!(actual[0], ("assistant", "Finished the work"), "{mode:?}");
    assert!(
        actual[1].1.contains("and add tests"),
        "{mode:?}: {actual:?}"
    );
    script.push(Reply::Text("Added the tests"));
    drop(script);
    fixture.wait_for_text("Added the tests");

    fixture.check_the_end();
}

#[test]
fn test_messages_are_delivered_in_bash() {
    check_delivery(Mode::Bash);
}

#[test]
fn test_messages_are_delivered_in_zsh() {
    check_delivery(Mode::Zsh);
}

#[test]
fn test_messages_are_delivered_in_the_interactive_mode() {
    check_delivery(Mode::Interactive);
}

fn check_edit(mode: Mode) {
    let Some(fixture) = terminal(mode, true).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.send_message("alpha");
    fixture.send_message("beta");
    fixture.wait_for_text("Waiting (tab to edit): alpha");
    fixture.wait_for_text("Waiting: beta");

    // Change the second message
    fixture.key("Tab");
    fixture.wait_for_text("Message to change");
    fixture.key("Down");
    fixture.key("Enter");
    fixture.wait_for_text("Change the message: beta");
    fixture.key("C-u");
    fixture.write("/gamma");
    fixture.key("Enter");
    fixture.wait_for_text("Waiting: /gamma");

    // Withdraw the first one
    fixture.key("Tab");
    fixture.wait_for_text("Message to change");
    fixture.key("Enter");
    fixture.wait_for_text("Change the message: alpha");
    fixture.key("C-u");
    fixture.key("Enter");
    fixture.wait_for_text("Withdrawn");
    fixture.wait_for_text("Waiting (tab to edit): /gamma");

    // Keep the only one
    fixture.key("Tab");
    fixture.wait_for_text("Change the message: /gamma");
    fixture.write(" unwanted");
    fixture.key("C-c");
    fixture.wait_for_text("Waiting (tab to edit): /gamma");

    script.push(Reply::Text("Finished the work"));
    script.push(Reply::Text("Did the rest"));
    drop(script);
    let request = fixture.wait_for_request();
    let actual = last(&request, 1);
    assert!(actual[0].1.contains("/gamma"), "{mode:?}: {actual:?}");
    let request = format!("{request:?}");
    let has_others = ["alpha", "beta", "unwanted"].map(|text| request.contains(text));
    assert_eq!(has_others, [false; 3], "{mode:?}: {request}");
    fixture.wait_for_text("Did the rest");
    fixture.wait_until("the footer without messages", || {
        !fixture.screen().contains("Waiting")
    });

    fixture.check_the_end();
}

#[test]
fn test_waiting_messages_are_edited_in_bash() {
    check_edit(Mode::Bash);
}

#[test]
fn test_waiting_messages_are_edited_in_zsh() {
    check_edit(Mode::Zsh);
}

#[test]
fn test_waiting_messages_are_edited_in_the_interactive_mode() {
    check_edit(Mode::Interactive);
}

fn check_error(mode: Mode) {
    let Some(fixture) = terminal(mode, true).unwrap() else {
        return;
    };

    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.write_message("touch");
    script.push(Reply::Refuse);
    drop(script);
    std::thread::sleep(Duration::from_millis(700));
    fixture.write(" unwanted");
    fixture.key("Enter");
    fixture.wait_for_the_end_of_input();
    fixture.wait_for_text("Not delivered");

    fixture.check_the_end();
    let actual = fixture.dir.path().join("work/unwanted").exists();
    assert!(!actual, "{mode:?}");
}

#[test]
fn test_text_typed_during_an_error_is_shown_in_bash() {
    check_error(Mode::Bash);
}

#[test]
fn test_text_typed_during_an_error_is_shown_in_zsh() {
    check_error(Mode::Zsh);
}

#[test]
fn test_text_typed_during_an_error_is_shown_in_the_interactive_mode() {
    check_error(Mode::Interactive);
}

fn check_ctrl_c(mode: Mode) {
    let Some(fixture) = terminal(mode, true).unwrap() else {
        return;
    };

    // In the input it only closes the input
    let script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.write_message("forget this");
    fixture.key("C-c");
    fixture.wait_for_the_end_of_input();
    fixture.send_message("keep this");
    assert!(!fixture.screen().contains("Not delivered"), "{mode:?}");

    // Outside it ends the turn
    fixture.key("C-c");
    fixture.wait_for_text("Not delivered");
    let screen = fixture.screen();
    assert!(!screen.contains("forget this"), "{mode:?}: {screen}");

    fixture.check_the_end();
    drop(script);
}

#[test]
fn test_ctrl_c_in_bash() {
    check_ctrl_c(Mode::Bash);
}

#[test]
fn test_ctrl_c_in_zsh() {
    check_ctrl_c(Mode::Zsh);
}

#[test]
fn test_ctrl_c_in_the_interactive_mode() {
    check_ctrl_c(Mode::Interactive);
}

#[test]
fn test_the_colon_only_opens_the_input() {
    let Some(fixture) = terminal(Mode::Bash, true).unwrap() else {
        return;
    };

    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.wait_for_text("\":\" to write a message · Ctrl+C to interrupt");
    fixture.write(":");
    fixture.wait_for_text(INPUT);
    let actual = fixture.screen();
    assert!(!actual.contains(&format!("{INPUT}: :")), "{actual}");
    // With a space from habit, as in the shell
    fixture.write(" the disk is full");
    fixture.key("Enter");
    fixture.wait_for_text("Queued the disk is full");
    script.push(Reply::Text("Finished the work"));
    script.push(Reply::Text("Cleaned up"));
    drop(script);
    fixture.wait_for_text("Cleaned up");

    fixture.check_the_end();
}

#[test]
fn test_a_command_opens_the_input_again() {
    let Some(fixture) = terminal(Mode::Bash, true).unwrap() else {
        return;
    };

    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.write_message("use tabs");
    fixture.key("C-u");
    fixture.write(":model");
    fixture.key("Enter");
    fixture.wait_for_text("Commands do not run while the agent works");
    fixture.key("C-c");
    fixture.wait_for_the_end_of_input();
    script.push(Reply::Text("Finished the work"));
    drop(script);
    fixture.wait_for_text("Finished the work");

    fixture.check_the_end();
    let actual = fixture.provider.take_requests().len();
    assert_eq!(actual, 0);
}

#[test]
fn test_no_input_opens_without_the_setting() {
    let Some(fixture) = terminal(Mode::Bash, false).unwrap() else {
        return;
    };

    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.write(":");
    std::thread::sleep(Duration::from_millis(500));
    let actual = fixture.screen();
    assert!(!actual.contains(INPUT), "{actual}");
    assert!(!actual.contains("to write a message"), "{actual}");
    fixture.key("BSpace");
    script.push(Reply::Text("Finished the work"));
    drop(script);
    fixture.wait_for_text("Finished the work");

    fixture.check_the_end();
}

fn check_switch(mode: Mode) {
    let Some(fixture) = terminal(mode, false).unwrap() else {
        return;
    };

    for is_on in [true, false] {
        let command = if mode == Mode::Interactive {
            "/experiments"
        } else {
            ":experiments"
        };
        fixture.line(command);
        fixture.wait_for_text("Messages while the agent works");
        fixture.write("Messages while");
        std::thread::sleep(Duration::from_millis(500));
        fixture.key("Enter");
        let config = fixture.dir.path().join(".wissetty.toml");
        fixture.wait_until("the saved setting", || {
            std::fs::read_to_string(&config)
                .unwrap()
                .contains(&format!("message_while_working = {is_on}"))
        });
        std::thread::sleep(Duration::from_millis(500));
        fixture.key("Escape");
        std::thread::sleep(Duration::from_millis(700));

        let mut script = fixture.provider.script.lock().unwrap();
        fixture.prompt(&format!("start {is_on}"));
        fixture.wait_for_request();
        std::thread::sleep(Duration::from_millis(700));
        let actual = fixture.screen().contains("to write a message");
        assert_eq!(actual, is_on, "{mode:?}: {}", fixture.screen());
        let answer = if is_on {
            "First answer"
        } else {
            "Second answer"
        };
        script.push(Reply::Text(answer));
        drop(script);
        fixture.wait_for_text(answer);
        std::thread::sleep(Duration::from_millis(700));
    }

    fixture.check_the_end();
}

#[test]
fn test_switch_applies_to_the_next_prompt_in_bash() {
    check_switch(Mode::Bash);
}

#[test]
fn test_switch_applies_to_the_next_prompt_in_zsh() {
    check_switch(Mode::Zsh);
}

#[test]
fn test_switch_applies_to_the_next_prompt_in_the_interactive_mode() {
    check_switch(Mode::Interactive);
}

const DURING_COMMAND: &str = "message_while_working = true\nmessage_during_command = true";

fn shell(command: &str) -> Reply {
    Reply::Calls(vec![(
        "shell",
        json!({ "command": command, "description": "Works" }),
    )])
}

fn is_running(process: &str) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", process.trim()])
        .output()
        .unwrap();
    let state = String::from_utf8(output.stdout).unwrap();
    !state.trim().is_empty() && !state.starts_with('Z')
}

fn check_messages_during_command(mode: Mode, settings: &str) {
    let settings = format!("{DURING_COMMAND}\n{settings}");
    let Some(fixture) = Terminal::new(mode, &settings).unwrap() else {
        return;
    };
    let work = fixture.dir.path().join("work");
    // In a file, because the title shows the text of the command
    let build = "printf '\\033[31mfirst line\\n'; printf 'built 10%%\\rbuilt 50%%'
until [ -f go ]; do sleep 0.1; done; printf '\\rbuilt all\\033[0m\\n'
cat; (: </dev/tty) || echo no terminal";
    std::fs::write(work.join("build"), build).unwrap();
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(shell("sh ./build"));
    drop(script);

    // The footer stays below the output
    fixture.wait_for_text("first line");
    fixture.wait_for_text("built 50%");
    fixture.wait_for_text("to write a message");
    let screen = fixture.screen();
    assert!(!screen.contains("built 10%"), "{mode:?}: {screen}");

    fixture.send_message("use tabs");
    fixture.wait_for_text("Waiting (tab to edit): use tabs");
    fixture.key("Tab");
    fixture.wait_for_text("Change the message: use tabs");
    fixture.key("C-u");
    fixture.write("use spaces");
    fixture.key("Enter");
    fixture.wait_for_text("Waiting (tab to edit): use spaces");

    let mut script = fixture.provider.script.lock().unwrap();
    std::fs::write(work.join("go"), "").unwrap();
    let request = fixture.wait_for_request();
    let actual = last(&request, 2);
    assert_eq!(actual[0].0, "tool", "{mode:?}: {actual:?}");
    assert!(actual[0].1.contains("built all"), "{mode:?}: {actual:?}");
    assert!(actual[0].1.contains("no terminal"), "{mode:?}: {actual:?}");
    assert!(!actual[0].1.contains("use "), "{mode:?}: {actual:?}");
    assert!(actual[1].1.contains("use spaces"), "{mode:?}: {actual:?}");
    fixture.wait_for_text("built all");
    fixture.wait_for_text("no terminal");

    // The command ends while the input is open
    script.push(shell(
        "echo second; until [ -f end ]; do sleep 0.1; done; printf rest",
    ));
    drop(script);
    fixture.wait_for_text("second");
    fixture.write_message("and add");
    let mut script = fixture.provider.script.lock().unwrap();
    std::fs::write(work.join("end"), "").unwrap();
    fixture.wait_for_request();
    fixture.write(" tests");
    fixture.key("Enter");
    fixture.wait_for_the_end_of_input();
    fixture.wait_for_text("rest");
    script.push(Reply::Text("Finished the work"));
    script.push(Reply::Text("Added the tests"));
    drop(script);
    let request = fixture.wait_for_request();
    let actual = last(&request, 1);
    assert!(
        actual[0].1.contains("and add tests"),
        "{mode:?}: {actual:?}"
    );
    fixture.wait_for_text("Added the tests");

    fixture.check_the_end();
}

#[test]
fn test_messages_during_a_command_in_bash() {
    check_messages_during_command(Mode::Bash, "");
}

#[test]
fn test_messages_during_a_command_in_zsh() {
    check_messages_during_command(Mode::Zsh, "");
}

#[test]
fn test_messages_during_a_command_in_the_interactive_mode() {
    check_messages_during_command(Mode::Interactive, "");
}

#[test]
fn test_messages_during_a_command_with_the_other_experiments() {
    for mode in [Mode::Bash, Mode::Interactive] {
        check_messages_during_command(mode, "agent_view = true\ntool_layout = true");
    }
}

fn check_ctrl_c_during_command(mode: Mode) {
    let Some(fixture) = Terminal::new(mode, DURING_COMMAND).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(shell("sleep 300 & echo $! > process; echo started; wait"));
    drop(script);
    fixture.wait_for_text("started");
    let process = fixture.wait_for_file("process");
    assert!(is_running(&process), "{mode:?}");
    fixture.send_message("keep this");

    fixture.key("C-c");

    fixture.wait_for_text("Not delivered");
    fixture.wait_until("the end of the program", || !is_running(&process));
    fixture.check_the_end();
}

#[test]
fn test_ctrl_c_ends_a_command_without_the_terminal_in_bash() {
    check_ctrl_c_during_command(Mode::Bash);
}

#[test]
fn test_ctrl_c_ends_a_command_without_the_terminal_in_zsh() {
    check_ctrl_c_during_command(Mode::Zsh);
}

#[test]
fn test_ctrl_c_ends_a_command_without_the_terminal_in_the_interactive_mode() {
    check_ctrl_c_during_command(Mode::Interactive);
}

#[test]
fn test_time_limit_ends_a_command_without_the_terminal() {
    let settings = format!("{DURING_COMMAND}\ntool_timeout_secs = 2");
    let Some(fixture) = Terminal::new(Mode::Bash, &settings).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(shell("sleep 300 & echo $! > process; wait"));
    script.push(Reply::Text("Finished the work"));
    drop(script);
    let process = fixture.wait_for_file("process");

    fixture.wait_for_text("Finished the work");

    fixture.wait_until("the end of the program", || !is_running(&process));
    fixture.check_the_end();
}

#[test]
fn test_time_limit_ends_the_programs_of_a_command() {
    let settings = "message_while_working = false\ntool_timeout_secs = 2";
    let Some(fixture) = Terminal::new(Mode::Bash, settings).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(shell("(sleep 300 & echo $! > process; wait) | cat"));
    script.push(Reply::Text("Finished the work"));
    drop(script);
    let process = fixture.wait_for_file("process");

    fixture.wait_for_text("Finished the work");

    fixture.wait_until("the end of the program", || !is_running(&process));
    fixture.check_the_end();
}

#[test]
fn test_footer_returns_after_the_question_about_the_permission() {
    let settings = format!("{DURING_COMMAND}\nrestricted = true");
    let Some(fixture) = Terminal::new(Mode::Bash, &settings).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(shell("echo started; until [ -f go ]; do sleep 0.1; done"));
    drop(script);
    fixture.wait_for_text("How would you like to proceed?");
    std::thread::sleep(Duration::from_millis(500));
    let screen = fixture.screen();
    assert!(!screen.contains("to write a message"), "{screen}");

    fixture.key("Enter");

    fixture.wait_for_text("to write a message");
    fixture.send_message("use tabs");
    let mut script = fixture.provider.script.lock().unwrap();
    std::fs::write(fixture.dir.path().join("work/go"), "").unwrap();
    let request = fixture.wait_for_request();
    let actual = last(&request, 1);
    assert!(actual[0].1.contains("use tabs"), "{actual:?}");
    script.push(Reply::Text("Finished the work"));
    drop(script);
    fixture.wait_for_text("Finished the work");

    fixture.check_the_end();
}

#[test]
fn test_command_of_a_subagent_keeps_the_terminal() {
    let Some(fixture) = Terminal::new(Mode::Bash, DURING_COMMAND).unwrap() else {
        return;
    };
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    script.push(Reply::Calls(vec![(
        "task",
        json!({ "tasks": ["Look around"], "agent_id": "wissetty" }),
    )]));
    script.push(shell(
        "echo waiting >ready; read -r line </dev/tty; echo \"got $line\" >answer",
    ));
    script.push(Reply::Text("Answer of the subagent"));
    script.push(Reply::Text("Finished the work"));
    drop(script);
    fixture.wait_for_file("ready");
    std::thread::sleep(Duration::from_millis(300));
    let screen = fixture.screen();
    assert!(!screen.contains("to write a message"), "{screen}");

    fixture.write(":typed");
    fixture.key("Enter");

    let actual = fixture.wait_for_file("answer");
    assert_eq!(actual.trim(), "got :typed");
    fixture.wait_for_text("Finished the work");
    fixture.check_the_end();
}

#[test]
fn test_parallel_commands_of_subagents_keep_the_terminal() {
    let Some(fixture) = Terminal::new(Mode::Bash, "").unwrap() else {
        return;
    };
    let work = fixture.dir.path().join("work");
    std::fs::write(work.join("notes.txt"), "Notes\n").unwrap();
    let is_footer_shown = || fixture.screen().contains("Ctrl+C to interrupt");
    let mut script = fixture.provider.script.lock().unwrap();
    fixture.prompt("start");
    fixture.wait_for_request();
    fixture.wait_until("the status line", is_footer_shown);
    script.push(Reply::Calls(vec![(
        "task",
        json!({ "tasks": ["Look here", "Look there"], "agent_id": "wissetty" }),
    )]));
    // The order of the subagents is not known, so both get the same command
    let command = "if mkdir lock 2>/dev/null; then until [ -f one ]; do sleep 0.1; done; \
                   else echo started >second; until [ -f two ]; do sleep 0.1; done; \
                   echo finished; fi";
    script.extend([shell(command), shell(command)]);
    drop(script);
    fixture.wait_until("both commands", || {
        fixture.screen().matches("mkdir lock").count() == 2
    });
    fixture.provider.take_requests();

    // The end of the first command
    let mut script = fixture.provider.script.lock().unwrap();
    std::fs::write(work.join("one"), "").unwrap();
    fixture.wait_for_request();
    fixture.wait_for_file("second");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!is_footer_shown(), "{}", fixture.screen());

    // The end of another tool
    script.push(Reply::Calls(vec![(
        "read",
        json!({ "file_path": work.join("notes.txt") }),
    )]));
    script.push(Reply::Text("Answer of the first subagent"));
    drop(script);
    fixture.wait_for_request();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!is_footer_shown(), "{}", fixture.screen());

    // The end of the last command
    let mut script = fixture.provider.script.lock().unwrap();
    std::fs::write(work.join("two"), "").unwrap();
    fixture.wait_for_request();
    fixture.wait_until("the status line", is_footer_shown);
    let screen = fixture.screen();
    let actual = screen.lines().any(|line| line.trim() == "finished");
    assert!(actual, "{screen}");
    script.push(Reply::Text("Answer of the second subagent"));
    script.push(Reply::Text("Finished the work"));
    drop(script);
    fixture.wait_for_text("Finished the work");
    fixture.check_the_end();
}
