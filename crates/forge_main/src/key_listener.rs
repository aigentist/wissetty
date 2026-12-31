use std::fs::File;
use std::io::{IsTerminal, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use forge_domain::MessageQueue;
use forge_select::TerminalListener;
use nix::libc;
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};
use nix::unistd::{getpgrp, tcgetpgrp};
use tokio::time::{Interval, MissedTickBehavior, interval};

const TICK: Duration = Duration::from_millis(30);
/// Settings that wait for a whole line and show it
const LINE_FLAGS: LocalFlags = LocalFlags::ICANON.union(LocalFlags::ECHO);

/// Reads the key with which the user starts a message while the agent works.
///
/// It uses the terminal only while no command and no prompt does. All other
/// keys are dropped.
pub struct KeyListener {
    tty: File,
    /// Settings of the terminal before the first change
    original: Termios,
    /// Exists while the listener has the terminal
    terminal: Option<TerminalListener>,
    interval: Interval,
    messages: MessageQueue,
    is_any_key: bool,
}

impl KeyListener {
    /// Returns whether the user can write in the terminal of this program.
    pub fn is_supported() -> bool {
        std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && std::io::stderr().is_terminal()
    }

    /// Creates a listener, or nothing if this program is not the foreground job
    /// of a terminal.
    ///
    /// # Arguments
    ///
    /// * `messages` - The queue of the turn. No key is read after it is closed.
    /// * `is_any_key` - Whether every printable character starts a message, and
    ///   not only `:`
    pub fn new(messages: MessageQueue, is_any_key: bool) -> Option<Self> {
        if !Self::is_supported() {
            return None;
        }
        // Opened again, so that only the reads of the listener do not wait
        let tty = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/tty")
            .ok()?;
        if !is_foreground(&tty) {
            return None;
        }
        let original = tcgetattr(&tty).ok()?;
        let mut interval = interval(TICK);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Some(Self {
            tty,
            original,
            terminal: None,
            interval,
            messages,
            is_any_key,
        })
    }

    /// Waits for the key that starts a message. The input of the queue is open
    /// from then on, until `close_input` is called.
    pub async fn next_key(&mut self) -> char {
        loop {
            self.interval.tick().await;
            if let Some(key) = self.poll() {
                return key;
            }
        }
    }

    /// Closes the input and adds the text to the queue, if there is one.
    pub fn close_input(&self, text: Option<String>) {
        self.messages.close_input(text);
    }

    fn poll(&mut self) -> Option<char> {
        if self.terminal.as_ref().is_some_and(|it| it.is_wanted()) {
            self.release();
        }
        // The system would stop a background job that changes the settings
        if !is_foreground(&self.tty) {
            return None;
        }
        if self.terminal.is_none() {
            self.terminal = Some(TerminalListener::try_new()?);
        }
        self.set_mode()?;
        self.messages.open_input(|| {
            let key = read_char(&self.tty)
                .filter(|key| *key == ':' || (self.is_any_key && !key.is_control()));
            if key.is_none() {
                discard(&self.tty);
            }
            key
        })
    }

    /// Turns off the line mode. A shell sets it again when it continues this
    /// program after Ctrl+Z.
    fn set_mode(&self) -> Option<()> {
        let mut mode = tcgetattr(&self.tty).ok()?;
        if mode.local_flags.intersects(LINE_FLAGS) || !mode.local_flags.contains(LocalFlags::ISIG) {
            mode.local_flags.remove(LINE_FLAGS);
            mode.local_flags.insert(LocalFlags::ISIG);
            tcsetattr(&self.tty, SetArg::TCSANOW, &mode).ok()?;
        }
        Some(())
    }

    /// Restores the settings and lets others use the terminal.
    fn release(&mut self) {
        if let Some(terminal) = self.terminal.take() {
            if is_foreground(&self.tty) {
                let _ = tcsetattr(&self.tty, SetArg::TCSANOW, &self.original);
            }
            drop(terminal);
        }
    }
}

impl Drop for KeyListener {
    fn drop(&mut self) {
        self.release();
    }
}

/// Returns whether this is the terminal of this program and this program is its
/// foreground job.
///
/// # Arguments
///
/// * `tty` - Open terminal
pub fn is_foreground(tty: impl AsFd) -> bool {
    tcgetpgrp(tty).is_ok_and(|group| group == getpgrp())
}

/// Reads one character. The rest stays in the terminal for the input line.
fn read_char(mut tty: &File) -> Option<char> {
    let mut bytes = Vec::with_capacity(4);
    let mut byte = [0];
    while bytes.len() < 4 && tty.read(&mut byte).is_ok_and(|length| length == 1) {
        bytes.extend(byte);
        if let Ok(text) = std::str::from_utf8(&bytes) {
            return text.chars().next();
        }
    }
    None
}

/// Drops everything typed so far, such as the rest of an escape sequence.
fn discard(mut tty: &File) {
    let mut buffer = [0; 1024];
    while tty.read(&mut buffer).is_ok_and(|length| length > 0) {}
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    use bstr::ByteSlice;
    use forge_select::TerminalUser;
    use nix::pty::openpty;
    use pretty_assertions::assert_eq;
    use tokio::time::timeout;

    use super::*;

    /// Set in the copy of the test program that runs in a terminal
    const IN_TERMINAL: &str = "WISSETTY_TEST_IN_TERMINAL";
    /// Printed when the copy waits for the next keys
    const READY: &str = "<ready>";

    /// Runs one test of this module as the job of an interactive shell in a new
    /// terminal and returns its exit code.
    ///
    /// # Arguments
    /// * `keys` - What is typed each time the test is ready
    fn run_in_terminal(test: &str, keys: &'static [&'static str]) -> anyhow::Result<String> {
        let pty = openpty(None, None)?;
        let mut command = Command::new("bash");
        command
            .args(["--norc", "-ic", r#""$0" --exact "$1"; echo "status=$?.""#])
            .arg(std::env::current_exe()?)
            .arg(format!("key_listener::tests::{test}"))
            .env(IN_TERMINAL, "1")
            .stdin(pty.slave.try_clone()?)
            .stdout(pty.slave.try_clone()?)
            .stderr(Stdio::from(pty.slave));
        // SAFETY: These functions may be called between fork and exec
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        drop(command);

        let (sender, receiver) = mpsc::channel();
        let mut master = File::from(pty.master);
        std::thread::spawn(move || {
            let mut output = String::new();
            let mut buffer = [0; 4096];
            let mut typed = 0;
            while let Ok(length @ 1..) = master.read(&mut buffer) {
                output.push_str(&buffer.get(..length).unwrap_or(&[]).to_str_lossy());
                while output.matches(READY).count() > typed {
                    let keys = keys.get(typed).copied().unwrap_or_default();
                    let _ = master.write_all(keys.as_bytes());
                    typed += 1;
                }
                let status = output
                    .split_once("status=")
                    .and_then(|(_, rest)| rest.split_once('.'));
                if let Some((status, _)) = status {
                    println!("{output}");
                    let _ = sender.send(status.to_string());
                    return;
                }
            }
        });
        let status = receiver.recv_timeout(Duration::from_secs(20));
        let _ = child.kill();
        child.wait()?;
        Ok(status?)
    }

    fn is_in_terminal() -> bool {
        std::env::var_os(IN_TERMINAL).is_some()
    }

    /// Asks for the next keys. The test library keeps the normal output.
    fn ready(mut tty: &File) {
        tty.write_all(READY.as_bytes()).unwrap();
    }

    fn flags(tty: &File) -> LocalFlags {
        tcgetattr(tty).unwrap().local_flags
    }

    /// Asks for keys twice and returns the key that each of them gave
    async fn keys(fixture: &mut KeyListener) -> [Option<char>; 2] {
        fixture.poll();
        ready(&fixture.tty);
        let first = timeout(Duration::from_millis(500), fixture.next_key()).await;
        ready(&fixture.tty);
        let second = timeout(Duration::from_secs(10), fixture.next_key()).await;
        [first.ok(), second.ok()]
    }

    #[tokio::test]
    async fn test_only_a_colon_opens_the_input_in_a_shell() {
        if is_in_terminal() {
            let mut fixture = KeyListener::new(MessageQueue::new(), false).unwrap();
            let actual = keys(&mut fixture).await;
            let expected = [None, Some(':')];
            assert_eq!(actual, expected);

            // The rest is for the input line
            let actual = read_char(&fixture.tty);
            let expected = Some('h');
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_only_a_colon_opens_the_input_in_a_shell",
            &["text\x1b[A\r", ":hi"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_any_character_opens_the_input_in_the_interactive_mode() {
        if is_in_terminal() {
            let mut fixture = KeyListener::new(MessageQueue::new(), true).unwrap();
            let actual = keys(&mut fixture).await;
            let expected = [None, Some('ż')];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_any_character_opens_the_input_in_the_interactive_mode",
            &["\x1b[A", "ż"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_mode_is_restored_for_a_command_and_at_the_end() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            let original = flags(&tty);
            let mut fixture = KeyListener::new(MessageQueue::new(), false).unwrap();

            fixture.poll();
            let listening = flags(&tty);
            let (user, _) = tokio::join!(
                TerminalUser::enter(),
                timeout(Duration::from_millis(200), fixture.next_key())
            );
            let for_command = flags(&tty);
            drop(user);
            fixture.poll();
            let again = flags(&tty);
            drop(fixture);
            let at_the_end = flags(&tty);

            let actual = [listening, for_command, again, at_the_end];
            let changed = original - LINE_FLAGS;
            let expected = [changed, original, changed, original];
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_mode_is_restored_for_a_command_and_at_the_end", &[]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_keys_stay_in_the_terminal_after_the_turn() {
        if is_in_terminal() {
            let messages = MessageQueue::new();
            let mut fixture = KeyListener::new(messages.clone(), true).unwrap();
            messages.close();
            fixture.poll();
            ready(&fixture.tty);
            let actual = timeout(Duration::from_millis(500), fixture.next_key()).await;
            assert!(actual.is_err());

            let actual = read_char(&fixture.tty);
            let expected = Some('l');
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_keys_stay_in_the_terminal_after_the_turn", &["ls"]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }
}
