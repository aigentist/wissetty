//! A real shell or the interactive mode of the real binary in a separate tmux
//! server, with a scripted provider on this machine.

use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;
use serde_json::Value;
use tempfile::TempDir;

use crate::scripted_provider::Provider;

const TIME_LIMIT: Duration = Duration::from_secs(30);
const PROMPT: &str = "READY>";
/// Prompt of the interactive mode
pub const CHEVRON: &str = "\u{f013e}";
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Bash,
    Zsh,
    Interactive,
}

/// Returns the first program with this name in the `PATH` of the test
fn find(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// A shell in the first pane of its own tmux server
pub struct Terminal {
    pub dir: TempDir,
    pub mode: Mode,
    pub provider: Provider,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.command().arg("kill-server").output();
    }
}

impl Terminal {
    /// Starts the shell, or returns nothing if a program for it is missing
    ///
    /// # Arguments
    ///
    /// * `settings` - Lines for the start of the configuration file
    pub fn new(mode: Mode, settings: &str) -> anyhow::Result<Option<Self>> {
        let name = if mode == Mode::Zsh { "zsh" } else { "bash" };
        let (Some(_), Some(shell)) = (find("tmux"), find(name)) else {
            println!("Skipped {mode:?}, because tmux or {name} is not installed");
            return Ok(None);
        };
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        std::fs::create_dir_all(home.join("bin"))?;
        std::fs::create_dir_all(home.join("work"))?;
        symlink(env!("CARGO_BIN_EXE_wissetty"), home.join("bin/wissetty"))?;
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
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
                provider.url
            ),
        )?;
        std::fs::write(
            home.join(".credentials.json"),
            r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
        )?;
        let completion = if mode == Mode::Zsh {
            "autoload -Uz compinit && compinit -u\n"
        } else {
            ""
        };
        let startup = format!("{completion}PS1='{PROMPT} '\neval \"$(wissetty {name} plugin)\"\n");
        std::fs::write(home.join(format!(".{name}rc")), startup)?;
        let arguments = if mode == Mode::Zsh {
            "-d -i".to_string()
        } else {
            format!("--rcfile {}/.bashrc -i", home.display())
        };

        let path = std::env::var("PATH")?;
        let terminal = Self { dir, mode, provider };
        let output = terminal
            .command()
            .args(["-f", "/dev/null", "new-session", "-d"])
            .args(["-x", "150", "-y", "40"])
            .arg(format!("{} {arguments}", shell.display()))
            .current_dir(home.join("work"))
            .env_clear()
            .env("PATH", format!("{}:{path}", home.join("bin").display()))
            .env("HOME", &home)
            .env("ZDOTDIR", &home)
            .env("WISSETTY_CONFIG", &home)
            .env("TERM", "xterm-256color")
            .env("LANG", "C.UTF-8")
            .output()?;
        anyhow::ensure!(output.status.success(), "tmux failed: {output:?}");
        terminal.wait_for_shell();
        terminal.line("stty -g >before");
        terminal.wait_for_file("before");
        if mode == Mode::Interactive {
            terminal.line("wissetty");
            terminal.wait_for_text(CHEVRON);
        }
        Ok(Some(terminal))
    }

    /// The real tmux with the server of this test
    fn command(&self) -> Command {
        let mut command = Command::new(find("tmux").expect("tmux was found before"));
        command.arg("-S").arg(self.dir.path().join("socket"));
        command
    }

    pub fn tmux(&self, arguments: &[&str]) -> String {
        let output = self.command().args(arguments).output().unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Visible text of the first pane
    pub fn screen(&self) -> String {
        self.tmux(&["capture-pane", "-p", "-J", "-t", "%0"])
    }

    pub fn wait_until(&self, what: &str, mut is_done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !is_done() {
            assert!(
                start.elapsed() < TIME_LIMIT,
                "{:?}: waited for {what}\n--- screen ---\n{}",
                self.mode,
                self.screen()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn wait_for_text(&self, text: &str) {
        self.wait_until(text, || self.screen().contains(text));
    }

    fn wait_for_shell(&self) {
        self.wait_until("the shell", || {
            self.screen()
                .trim_end()
                .lines()
                .last()
                .is_some_and(|line| line.trim_end() == PROMPT)
        });
    }

    pub fn wait_for_file(&self, name: &str) -> String {
        let path = self.dir.path().join("work").join(name);
        let read = || std::fs::read_to_string(&path).unwrap_or_default();
        self.wait_until(name, || read().ends_with('\n'));
        read()
    }

    /// Waits for the next request and returns its messages without the system
    /// prompt
    pub fn wait_for_request(&self) -> Vec<Value> {
        let mut requests = vec![];
        self.wait_until("a request", || {
            requests.extend(self.provider.take_requests());
            !requests.is_empty()
        });
        assert_eq!(requests.len(), 1, "{:?}", self.mode);
        let mut messages = requests.remove(0);
        messages.retain(|message| message["role"] != "system");
        messages
    }

    pub fn write(&self, text: &str) {
        self.tmux(&["send-keys", "-t", "%0", "-l", text]);
    }

    pub fn key(&self, key: &str) {
        self.tmux(&["send-keys", "-t", "%0", key]);
    }

    pub fn line(&self, text: &str) {
        self.write(text);
        self.wait_for_text(text);
        self.key("Enter");
    }

    /// Starts a turn
    pub fn prompt(&self, text: &str) {
        if self.mode == Mode::Interactive {
            self.line(text);
        } else {
            self.line(&format!(": {text}"));
        }
    }

    /// Checks that the program and the shell work normally after the turn and
    /// that nothing typed was run as a command
    pub fn check_the_end(&self) {
        if self.mode == Mode::Interactive {
            self.wait_until("the prompt of the interactive mode", || {
                self.screen()
                    .trim_end()
                    .lines()
                    .last()
                    .is_some_and(|line| line.starts_with(CHEVRON))
            });
            self.line("/exit");
        }
        self.wait_for_shell();
        let screen = self.screen();
        assert!(!screen.contains("command not found"), "{screen}");
        self.line("stty -g >after");
        let actual = self.wait_for_file("after");
        let expected = self.wait_for_file("before");
        assert_eq!(actual, expected, "{:?}", self.mode);
    }
}
