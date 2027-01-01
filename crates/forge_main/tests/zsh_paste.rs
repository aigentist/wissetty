//! Pastes long texts into a real interactive ZSH with the generated plugin and
//! a stand-in for Wissetty. The tests do nothing if ZSH is not installed.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use bstr::ByteSlice;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use pretty_assertions::assert_eq;

const BINARY: &str = env!("CARGO_BIN_EXE_wissetty");
const PROMPT: &str = "READY> ";
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// An interactive ZSH.
struct Terminal {
    input: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    /// Output that no wait has consumed yet
    unseen: Vec<u8>,
    home: tempfile::TempDir,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
}

impl Terminal {
    /// Starts ZSH with a script as the editor, or returns nothing without ZSH
    fn new(editor: &str) -> Option<Self> {
        if Command::new("zsh").args(["-f", "-c", ""]).output().is_err() {
            eprintln!("ZSH is missing, so the test does nothing");
            return None;
        }
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        let programs = [
            ("wissetty", include_str!("bash/wissetty.sh").to_string()),
            ("editor", format!("#!/bin/sh\n{editor}\n")),
        ];
        for (name, script) in programs {
            std::fs::write(path.join(name), script).unwrap();
            std::fs::set_permissions(path.join(name), PermissionsExt::from_mode(0o755)).unwrap();
        }
        std::fs::write(path.join("out-conversation"), "c1").unwrap();
        std::fs::write(
            path.join("out-list"),
            "COMMAND TYPE DESCRIPTION\nsage AGENT Research\n",
        )
        .unwrap();
        std::fs::write(path.join("history"), "old\n").unwrap();
        std::fs::write(
            path.join(".zshrc"),
            format!(
                "PS1='{PROMPT}'\nHISTFILE=$HOME/history HISTSIZE=100 SAVEHIST=100\n\
                 setopt inc_append_history hist_ignore_space\nbindkey -e\n\
                 eval \"$($WISSETTY_TEST_BINARY zsh plugin)\"\n"
            ),
        )
        .unwrap();

        let mut command = CommandBuilder::new("zsh");
        command.args(["-d", "-i"]);
        command.cwd(path);
        command.env_clear();
        for (name, value) in [
            ("HOME", path.to_str().unwrap()),
            ("PATH", &std::env::var("PATH").unwrap()),
            ("WISSETTY_BIN", path.join("wissetty").to_str().unwrap()),
            ("WISSETTY_EDITOR", path.join("editor").to_str().unwrap()),
            ("WISSETTY_TEST_BINARY", BINARY),
            ("TERM", "xterm"),
            ("LC_ALL", locale()),
        ] {
            command.env(name, value);
        }
        let size = PtySize { rows: 60, cols: 200, ..Default::default() };
        let pair = native_pty_system().openpty(size).unwrap();
        let child = pair.slave.spawn_command(command).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let (sender, output) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 65536];
            while let Ok(length @ 1..) = reader.read(&mut buffer) {
                if sender.send(buffer[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut terminal = Self {
            input: pair.master.take_writer().unwrap(),
            output,
            unseen: Vec::new(),
            home,
            child,
            _master: pair.master,
        };
        terminal.wait_for_prompt();
        Some(terminal)
    }

    fn send(&mut self, keys: &str) {
        self.input.write_all(keys.as_bytes()).unwrap();
        self.input.flush().unwrap();
    }

    /// Waits until a text appears and drops the output up to its end
    fn wait_for(&mut self, text: &str) {
        loop {
            if let Some(start) = self.unseen.find(text) {
                self.unseen.drain(..start + text.len());
                return;
            }
            let Ok(output) = self.output.recv_timeout(TIME_LIMIT) else {
                panic!("{text:?} should appear in {:?}", self.unseen.as_bstr());
            };
            self.unseen.extend(output);
        }
    }

    /// Waits until ZSH shows an empty line
    fn wait_for_prompt(&mut self) {
        self.wait_for(&format!("{PROMPT}\x1b[K"));
    }

    fn run(&mut self, line: &str) {
        self.send(line);
        self.send("\r");
        self.wait_for_prompt();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.path().join(name)).unwrap()
    }

    /// Returns the prompts that were sent to an agent
    fn prompts(&self) -> Vec<String> {
        self.read("calls")
            .split_terminator('\x02')
            .filter_map(|call| {
                let args: Vec<_> = call.split('\x01').next()?.split('\0').collect();
                (args.get(2) == Some(&"-p")).then(|| args[3].to_string())
            })
            .collect()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn locale() -> &'static str {
    if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    }
}

/// Returns the placeholder of a paste with 11 lines
fn placeholder(number: usize) -> String {
    format!("[Pasted\u{a0}text\u{a0}#{number},\u{a0}11\u{a0}lines]")
}

/// Returns 11 lines, just enough for a placeholder
fn long_text(name: &str) -> String {
    let lines: Vec<_> = (1..=11).map(|line| format!("{name} {line}")).collect();
    lines.join("\n")
}

/// Returns the keys that a terminal sends for a paste
fn paste(text: &str) -> String {
    format!("\x1b[200~{}\x1b[201~", text.replace('\n', "\r"))
}

#[test]
fn test_long_pastes() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let (first, second) = (long_text("$HOME !! \\n *"), long_text("two"));
    // The text ends with a line break, and the other one contains a placeholder
    let second = format!("{} {second}", placeholder(1));
    fixture.send(&format!(": see {}", paste(&format!("{first}\n"))));
    fixture.wait_for(&placeholder(1));
    fixture.send(&format!(" and {}", paste(&second)));
    fixture.wait_for(&placeholder(2));
    fixture.run(" end");
    // Without a space before the paste
    fixture.run(&format!(":sage{}", paste(&first)));
    fixture.run(&format!(":{}", paste(&first)));
    fixture.run(&format!(":.{}", paste(&first)));
    // Ten lines and other command lines stay as they are
    let short = "short\n".repeat(9) + "short";
    fixture.run(&format!(": {}", paste(&short)));
    fixture.run(&format!("echo >other '{}'", paste(&second)));
    let actual = (fixture.prompts(), fixture.read("other"));
    let expected = (
        vec![
            format!("see {first}\n and {second} end"),
            first.clone(),
            first.clone(),
            first,
            short,
        ],
        format!("{second}\n"),
    );
    assert_eq!(actual, expected);
    let actual = fixture.read("calls").matches("\0--follow-up").count();
    assert_eq!(actual, 1);
}

#[test]
fn test_only_a_dot_and_a_space_ask_for_follow_up_prompts() {
    let Some(mut fixture) = Terminal::new("echo edited >>\"$1\"") else {
        return;
    };
    for line in [": a", ": . b", ":.c", ":.. d"] {
        fixture.run(line);
    }
    assert!(!fixture.read("calls").contains("--follow-up"));
    fixture.send(":. e\x1be");
    fixture.wait_for("edited");
    fixture.run("");
    let calls = fixture.read("calls");
    let actual = (fixture.prompts(), calls.contains("\0--follow-up"));
    let expected = (["a", ". b", "e\nedited"].map(String::from).to_vec(), true);
    assert_eq!(actual, expected);
}

#[test]
fn test_changed_placeholders_are_text() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let typed = "[Pasted text #1, 11 lines]";
    fixture.send(&format!(": a {}", paste(&long_text("one"))));
    fixture.wait_for(&placeholder(1));
    fixture.run(&format!("\x7f {typed}"));
    let actual = fixture.prompts();
    let expected = vec![format!(
        "a {} {typed}",
        placeholder(1).trim_end_matches(']')
    )];
    assert_eq!(actual, expected);
}

#[test]
fn test_history_has_the_complete_paste_in_a_new_shell() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let text = long_text("a \\n b \\\n");
    fixture.run(&format!(": see {} end", paste(&text)));
    fixture.run(" exec zsh -d -i");
    fixture.send("\x1b[A");
    fixture.wait_for("end");
    fixture.run("");
    let actual = fixture.prompts();
    let expected = vec![format!("see {text} end"); 2];
    assert_eq!(actual, expected);
}

#[test]
fn test_up_arrow_recalls_the_last_prompt() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let text = long_text("one");
    fixture.run(&format!(": see {} end", paste(&text)));
    fixture.run("\x1b[A");
    fixture.run(": short");
    fixture.run("\x1b[A edited");
    // The entry that was recalled and changed has its old text again
    fixture.run("\x1b[A\x1b[A");
    let actual = fixture.prompts();
    let expected = vec![
        format!("see {text} end"),
        format!("see {text} end"),
        "short".to_string(),
        "short edited".to_string(),
        "short".to_string(),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_editor_opens_the_complete_paste() {
    let Some(mut fixture) = Terminal::new("cat \"$1\" >>\"$HOME/edited\"; exit 1") else {
        return;
    };
    let text = long_text("one");
    fixture.send(&format!(": see {}", paste(&text)));
    fixture.wait_for(&placeholder(1));
    fixture.send("\x1be");
    // The line comes back with the placeholder and still works
    fixture.wait_for(&placeholder(1));
    fixture.run("");
    fixture.run(&format!(":edit {}", paste(&text)));
    let actual = (fixture.read("edited"), fixture.prompts());
    let expected = (format!("see {text}\n{text}\n"), vec![format!("see {text}")]);
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_v_attaches_the_image_at_the_cursor() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let answer = |fixture: &Terminal, text: &str| {
        std::fs::write(fixture.home.path().join("out-paste-image"), text).unwrap();
    };
    answer(&fixture, "There is no image.");
    fixture.send(": see  end\x1b[D\x1b[D\x1b[D\x1b[D\x1bv");
    fixture.wait_for("There is no image.");
    answer(&fixture, "@[/tmp/ą b.png]");
    fixture.send("\x1bv");
    fixture.wait_for("b.png]");
    // Without output, as while the experiment is off, the line stays
    answer(&fixture, "");
    fixture.send("\x1bv");
    fixture.run("");
    let actual = fixture.prompts();
    let expected = vec!["see @[/tmp/ą b.png] end".to_string()];
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_v_of_the_user_is_kept() {
    let Some(mut fixture) = Terminal::new("") else {
        return;
    };
    let path = fixture.home.path().join(".zshrc");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("bindkey -s '^[v' 'mine'\n{config}")).unwrap();
    fixture.run(" exec zsh -d -i");
    fixture.run(": \x1bv");
    let actual = fixture.prompts();
    let expected = vec!["mine".to_string()];
    assert_eq!(actual, expected);
}
