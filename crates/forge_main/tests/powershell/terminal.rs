//! Runs PowerShell with the plugin in a pseudo terminal.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use derive_setters::Setters;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tempfile::TempDir;

pub const BINARY: &str = env!("CARGO_BIN_EXE_wissetty");
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// Returns the PowerShell to test.
pub fn pwsh() -> Option<&'static Path> {
    static PWSH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PWSH.get_or_init(|| {
        if let Some(path) = std::env::var_os("WISSETTY_TEST_PWSH") {
            return Some(path.into());
        }
        // The full path, because a test puts another `pwsh` in front of it
        let output = Command::new("pwsh")
            .args(["-NoProfile", "-Command", "(Get-Process -Id $PID).Path"])
            .output();
        if output.is_err() {
            eprintln!("PowerShell is missing, so the test does nothing");
        }
        Some(output.ok()?.stdout.trim_end().to_path().unwrap().into())
    })
    .as_deref()
}

/// Compiles the program that takes the place of wissetty. Its path contains a
/// space and a quote.
fn stand_in() -> &'static Path {
    static STAND_IN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = STAND_IN.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        let path = folder
            .path()
            .join(format!("it's a wissetty{}", std::env::consts::EXE_SUFFIX));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/powershell/stand_in.rs");
        let status = Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&path)
            .arg(source)
            .status()
            .unwrap();
        assert!(status.success());
        (folder, path)
    });
    path
}

/// Returns a script that the binary generates.
pub fn generated(script: &str) -> String {
    let output = Command::new(BINARY)
        .args(["powershell", script])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// How a PowerShell is started.
#[derive(Setters)]
#[setters(into)]
pub struct Session {
    /// Script that runs before the plugin is loaded.
    before: String,
    /// Script that runs after the plugin was loaded.
    after: String,
    /// Answers of the stand-in, by the start of its arguments.
    answers: Vec<(&'static str, &'static str)>,
    /// Whether the theme is loaded.
    theme: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            before: String::new(),
            after: String::new(),
            answers: vec![("conversation new", "id-1")],
            theme: false,
        }
    }
}

impl Session {
    /// Starts PowerShell and waits for its first prompt. Returns nothing
    /// without PowerShell.
    pub fn start(self) -> Option<Terminal> {
        let pwsh = pwsh()?;
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        // The extended paths of Windows are unusual for programs
        let home = PathBuf::from(home.to_string_lossy().trim_start_matches(r"\\?\"));
        let answers: String = self
            .answers
            .iter()
            .map(|(command, answer)| format!("{command}\x1f{answer}\x1e"))
            .collect();
        std::fs::write(home.join("answers"), answers).unwrap();
        std::fs::write(home.join("plugin.txt"), generated("plugin")).unwrap();
        std::fs::write(home.join("theme.txt"), generated("theme")).unwrap();

        let load = "Get-Content -Raw plugin.txt | Invoke-Expression\n";
        let theme = "Get-Content -Raw theme.txt | Invoke-Expression\n";
        let init = format!(
            "Set-PSReadLineOption -PredictionSource None -HistorySavePath \"$PWD/history.txt\"\n\
             function prompt {{ $global:Prompts++; \"READY$Prompts> \" }}\n\
             {}\n{load}{}{}\n",
            self.before,
            if self.theme { theme } else { "" },
            self.after
        );
        std::fs::write(home.join("init.ps1"), init).unwrap();

        let mut command = CommandBuilder::new(pwsh);
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-NoExit",
            "-File",
        ]);
        command.arg(home.join("init.ps1"));
        command.cwd(&home);
        for (name, _) in std::env::vars() {
            if ["WISSETTY_", "FORGE_", "_WISSETTY_", "XDG_"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                command.env_remove(name);
            }
        }
        command.env("HOME", &home);
        command.env("TERM", "xterm-256color");
        command.env("POWERSHELL_TELEMETRY_OPTOUT", "1");
        command.env("POWERSHELL_UPDATECHECK", "Off");
        command.env("WISSETTY_BIN", stand_in());
        command.env("WISSETTY_TEST_FOLDER", &home);

        let size = PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).unwrap();
        let child = pair.slave.spawn_command(command).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let input = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let output = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        std::thread::spawn({
            let (input, output) = (input.clone(), output.clone());
            move || {
                let mut buffer = [0; 4096];
                while let Ok(count @ 1..) = reader.read(&mut buffer) {
                    // A terminal answers where the cursor is
                    for window in buffer[..count].windows(4) {
                        if window == b"\x1b[6n" {
                            let mut input = input.lock().unwrap();
                            let _ = input.write_all(b"\x1b[5;1R");
                            let _ = input.flush();
                        }
                    }
                    output.0.lock().unwrap().extend(&buffer[..count]);
                    output.1.notify_all();
                }
            }
        });

        let mut terminal = Terminal {
            input,
            output,
            child,
            home,
            prompts: 0,
            sign: if self.theme { "\u{276f}" } else { ">" },
            seen: 0,
            _master: pair.master,
            _folder: folder,
        };
        terminal.wait_for_prompt();
        Some(terminal)
    }
}

type Output = Arc<(Mutex<Vec<u8>>, Condvar)>;

/// A running PowerShell.
pub struct Terminal {
    input: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Output,
    child: Box<dyn Child + Send + Sync>,
    home: PathBuf,
    prompts: usize,
    /// End of the prompt, which the theme changes. Without the space after it,
    /// because Windows can move the cursor instead of writing the space.
    sign: &'static str,
    seen: usize,
    _master: Box<dyn MasterPty + Send>,
    _folder: TempDir,
}

impl Terminal {
    /// Returns the working directory.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Types keys at once, like a paste.
    pub fn send(&mut self, keys: &str) {
        let mut input = self.input.lock().unwrap();
        input.write_all(keys.as_bytes()).unwrap();
        input.flush().unwrap();
    }

    /// Returns the whole output with its escape sequences.
    pub fn raw(&self) -> String {
        self.output.0.lock().unwrap().to_str_lossy().into_owned()
    }

    /// Waits until a text appears after the last one that was waited for.
    /// Returns the output before it, without colors.
    pub fn wait_for(&mut self, text: &str) -> String {
        let deadline = Instant::now() + TIME_LIMIT;
        let mut output = self.output.0.lock().unwrap();
        loop {
            let all = strip_ansi_escapes::strip_str(output.to_str_lossy());
            let new = all.get(self.seen..).unwrap_or_default();
            if let Some((before, _)) = new.split_once(text) {
                self.seen += before.len() + text.len();
                return before.to_string();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "{text:?} should appear in {new:?}");
            output = self.output.1.wait_timeout(output, left).unwrap().0;
        }
    }

    /// Waits for the next prompt. Returns the output before it.
    pub fn wait_for_prompt(&mut self) -> String {
        // The number tells a new prompt from one that is only drawn again.
        // PowerShell may also call the function without showing the prompt.
        let mut output = String::new();
        loop {
            output.push_str(&self.wait_for("READY"));
            let number = self.wait_for(self.sign).trim().parse().unwrap_or_default();
            if number > self.prompts {
                self.prompts = number;
                break;
            }
        }
        // PSReadLine starts after the prompt was printed
        std::thread::sleep(Duration::from_millis(200));
        output
    }

    /// Submits a line with Enter and waits for the next prompt. Returns the
    /// output in between.
    pub fn run(&mut self, line: &str) -> String {
        self.send(line);
        self.send("\r");
        self.wait_for_prompt()
    }

    /// Returns the value of an expression.
    pub fn value(&mut self, expression: &str) -> String {
        self.run(&format!("Set-Content value.txt ({expression})"));
        self.file("value.txt").trim_end().to_string()
    }

    /// Returns the content of a file in the working directory.
    pub fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }

    /// Returns the calls of the stand-in in their order: the arguments, and the
    /// variables that it received.
    pub fn calls(&self) -> Vec<(Vec<String>, Vec<String>)> {
        self.file("calls")
            .split_terminator('\x1e')
            .map(|call| {
                let mut parts = call.split('\x1d');
                let arguments = parts.next().unwrap().split('\x1f');
                (
                    arguments.map(str::to_string).collect(),
                    parts.map(str::to_string).collect(),
                )
            })
            .collect()
    }

    /// Returns the calls as lines, without the agent and the variables.
    pub fn lines(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .map(|(arguments, _)| {
                let start = if arguments[0] == "--agent" { 2 } else { 0 };
                arguments[start..].join(" ")
            })
            .collect()
    }

    /// Returns the texts that were sent to an agent.
    pub fn prompts(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|(arguments, _)| arguments.get(2).is_some_and(|name| name == "-p"))
            .map(|(arguments, _)| arguments[3].clone())
            .collect()
    }

    /// Waits until a text was sent to an agent. Returns all of them, or none
    /// after the time limit.
    pub fn wait_for_sent(&self) -> Vec<String> {
        let deadline = Instant::now() + TIME_LIMIT;
        while self.prompts().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.prompts()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
