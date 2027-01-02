use std::fs::File;
use std::io::{IsTerminal, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_domain::MessageQueue;
use forge_select::{TerminalListener, TerminalUser};
use nix::libc;
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};
use nix::unistd::{getpgrp, tcgetpgrp};
use tokio::time::{Interval, MissedTickBehavior, interval};

use crate::key::Key;

const TICK: Duration = Duration::from_millis(30);
/// How long the rest of a key may take to arrive. After an escape without a
/// rest, the user pressed the escape key.
const SEQUENCE_WAIT: Duration = Duration::from_millis(100);
/// Settings that wait for a whole line and show it
const LINE_FLAGS: LocalFlags = LocalFlags::ICANON.union(LocalFlags::ECHO);
const ESCAPE: u8 = 0x1b;
const TAB: char = '\t';

/// Settings to restore, while a listener or a query has the terminal.
///
/// The lock is held only for calls that neither panic nor wait, so the panic
/// hook can always take it.
static SAVED: Mutex<Option<SavedSettings>> = Mutex::new(None);

struct SavedSettings {
    tty: Arc<File>,
    settings: Termios,
}

impl SavedSettings {
    /// Returns whether this program may change the settings. The system would
    /// stop a background job that tries.
    fn restore(&self) -> bool {
        let is_foreground = is_foreground(&self.tty);
        if is_foreground {
            let _ = tcsetattr(&self.tty, SetArg::TCSANOW, &self.settings);
        }
        is_foreground
    }
}

fn saved() -> MutexGuard<'static, Option<SavedSettings>> {
    SAVED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Restores the terminal settings that the active listener saved. That listener
/// does not change them again until it has released the terminal.
///
/// It can be called from a panic hook or another thread at any time. It does
/// nothing without an active listener or in a background job.
pub fn restore_terminal() {
    let mut saved = saved();
    if saved.as_ref().is_some_and(SavedSettings::restore) {
        *saved = None;
    }
}

/// Changes the terminal settings until `restore_settings` or
/// `restore_terminal` is called.
///
/// # Arguments
///
/// * `tty` - Open terminal, which no listener uses
/// * `change` - Changes a copy of the current settings
///
/// # Errors
///
/// Returns an error if the settings cannot be read or changed.
pub fn change_settings(tty: &Arc<File>, change: impl FnOnce(&mut Termios)) -> nix::Result<()> {
    // Locked, so that `restore_terminal` runs before or after both steps
    let mut saved = saved();
    let settings = tcgetattr(tty)?;
    let mut changed = settings.clone();
    change(&mut changed);
    tcsetattr(tty, SetArg::TCSANOW, &changed)?;
    *saved = Some(SavedSettings { tty: tty.clone(), settings });
    Ok(())
}

/// Restores the saved terminal settings, if there are any, and forgets them.
pub fn restore_settings() {
    if let Some(saved) = saved().take() {
        saved.restore();
    }
}

/// Reads the keys that the user presses while the agent works: the start of a
/// message and the keys of the agent view.
///
/// It uses the terminal only while no command and no prompt does. All other
/// keys are dropped.
pub struct KeyListener {
    tty: Arc<File>,
    /// Settings of the terminal before the first change
    original: Termios,
    /// Exists while the listener has the terminal
    terminal: Option<TerminalListener>,
    interval: Interval,
    messages: Option<MessageQueue>,
    is_any_key: bool,
    is_navigation: bool,
    /// Start of a key whose rest has not arrived
    pending: Vec<u8>,
    /// When the last byte of `pending` was read
    pending_since: Instant,
    before_release: fn(),
}

impl KeyListener {
    /// Returns whether the user can write in the terminal of this program.
    pub fn is_supported() -> bool {
        std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && std::io::stderr().is_terminal()
    }

    /// Creates a listener, or nothing if this program is not the foreground job
    /// of a terminal. Navigation is off.
    ///
    /// # Arguments
    ///
    /// * `messages` - The queue of the turn, if the user can write messages. No
    ///   message is started after it is closed.
    /// * `is_any_key` - Whether every printable character starts a message, and
    ///   not only `:`
    /// * `before_release` - Called each time before the listener restores the
    ///   settings and lets others use the terminal, also when it is dropped
    pub fn new(
        messages: Option<MessageQueue>,
        is_any_key: bool,
        before_release: fn(),
    ) -> Option<Self> {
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
            tty: Arc::new(tty),
            original,
            terminal: None,
            interval,
            messages,
            is_any_key,
            is_navigation: false,
            pending: Vec::new(),
            pending_since: Instant::now(),
            before_release,
        })
    }

    /// Turns the navigation keys on or off. While they are on, typed text that
    /// does not start a message is dropped. Without messages, the terminal is
    /// released when they are turned off.
    ///
    /// While they are on, the listener keeps the terminal until `release` is
    /// called, so that the caller can clear the screen before.
    ///
    /// # Arguments
    ///
    /// * `is_on` - Whether `next_key` returns navigation keys
    pub fn set_navigation(&mut self, is_on: bool) {
        self.is_navigation = is_on;
        if !is_on {
            self.pending.clear();
            if self.messages.is_none() {
                self.release();
            }
        }
    }

    /// Returns whether a command or a prompt waits until the listener releases
    /// the terminal.
    fn is_wanted(&self) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(TerminalListener::is_wanted)
    }

    /// Waits for the next key. After `Key::Message` the input of the queue is
    /// open, until `close_input` is called.
    pub async fn next_key(&mut self) -> Key {
        loop {
            self.interval.tick().await;
            if let Some(key) = self.poll() {
                // More keys can be there already, such as from a mouse wheel
                self.interval.reset_immediately();
                return key;
            }
        }
    }

    /// Closes the input and adds the text to the queue, if there is one.
    pub fn close_input(&self, text: Option<String>) {
        if let Some(messages) = &self.messages {
            messages.close_input(text);
        }
    }

    fn poll(&mut self) -> Option<Key> {
        if self.is_wanted() {
            if self.is_navigation {
                return Some(Key::Wanted);
            }
            self.release();
        }
        if !self.is_navigation && self.messages.is_none() {
            return None;
        }
        // The system would stop a background job that changes the settings
        if !is_foreground(&self.tty) || !self.take_terminal() {
            return None;
        }
        self.set_mode()?;
        if self.is_navigation {
            self.read_key()
        } else {
            self.read_message()
        }
    }

    /// Takes the terminal if it is free. Returns whether no command and no
    /// prompt uses it. A background job gets this answer without taking it.
    pub fn take_terminal(&mut self) -> bool {
        if self.terminal.is_some() {
            return !self.is_wanted();
        }
        if !is_foreground(&self.tty) {
            return !TerminalUser::is_active();
        }
        self.terminal = TerminalListener::try_new();
        if self.terminal.is_some() {
            *saved() =
                Some(SavedSettings { tty: self.tty.clone(), settings: self.original.clone() });
        }
        self.terminal.is_some()
    }

    /// Reads the start of a message, or drops everything typed so far.
    fn read_message(&self) -> Option<Key> {
        let mut is_edit = false;
        let message = self.messages.as_ref()?.open_input(|| {
            let key = read_char(&self.tty);
            is_edit = key == Some(TAB);
            let key = key.filter(|key| self.is_message(*key));
            if key.is_none() && !is_edit {
                discard(&self.tty);
            }
            key.map(Key::Message)
        });
        message.or(is_edit.then_some(Key::Edit))
    }

    /// Reads a navigation key or the start of a message. The bytes are read one
    /// by one, so that the text after the start of a message stays in the
    /// terminal.
    fn read_key(&mut self) -> Option<Key> {
        while let Some(byte) = read_byte(&self.tty) {
            self.push(byte);
            match parse(&self.pending) {
                Parsed::Incomplete => {}
                Parsed::Key(key) => {
                    self.pending.clear();
                    return Some(key);
                }
                Parsed::Char(key) => {
                    self.pending.clear();
                    if key == TAB && self.messages.is_some() {
                        return Some(Key::Edit);
                    }
                    if self.is_message(key) && self.open_input() {
                        return Some(Key::Message(key));
                    }
                    self.discard_text();
                }
                Parsed::Unknown => self.pending.clear(),
                Parsed::Interrupted => self.pending = vec![ESCAPE],
            }
        }
        if self.pending.is_empty() || self.pending_since.elapsed() < SEQUENCE_WAIT {
            return None;
        }
        let is_escape = self.pending.iter().all(|byte| *byte == ESCAPE);
        self.pending.clear();
        is_escape.then_some(Key::Escape)
    }

    fn push(&mut self, byte: u8) {
        self.pending.push(byte);
        self.pending_since = Instant::now();
    }

    fn is_message(&self, key: char) -> bool {
        key == ':' || (self.is_any_key && !key.is_control())
    }

    /// Returns whether the turn still takes messages.
    fn open_input(&self) -> bool {
        self.messages
            .as_ref()
            .is_some_and(|it| it.open_input(|| Some(())).is_some())
    }

    /// Drops the text up to the next sequence. A line break in a pasted text is
    /// not the enter key.
    fn discard_text(&mut self) {
        while let Some(byte) = read_byte(&self.tty) {
            if byte == ESCAPE {
                self.push(byte);
                return;
            }
        }
    }

    /// Turns off the line mode. A shell sets it again when it continues this
    /// program after Ctrl+Z.
    fn set_mode(&self) -> Option<()> {
        // Locked, so that the settings do not change after `restore_terminal`
        let saved = saved();
        saved.as_ref()?;
        let mut mode = tcgetattr(&self.tty).ok()?;
        if mode.local_flags.intersects(LINE_FLAGS) || !mode.local_flags.contains(LocalFlags::ISIG) {
            mode.local_flags.remove(LINE_FLAGS);
            mode.local_flags.insert(LocalFlags::ISIG);
            tcsetattr(&self.tty, SetArg::TCSANOW, &mode).ok()?;
        }
        Some(())
    }

    /// Restores the settings and lets others use the terminal.
    pub fn release(&mut self) {
        if let Some(terminal) = self.terminal.take() {
            (self.before_release)();
            self.pending.clear();
            restore_settings();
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

fn read_byte(mut tty: &File) -> Option<u8> {
    let mut byte = [0];
    tty.read(&mut byte)
        .is_ok_and(|length| length == 1)
        .then_some(byte[0])
}

/// Reads one character. The rest stays in the terminal for the input line.
fn read_char(tty: &File) -> Option<char> {
    let mut bytes = Vec::with_capacity(4);
    while bytes.len() < 4 {
        bytes.push(read_byte(tty)?);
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

/// What the bytes from the terminal mean so far
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parsed {
    /// More bytes are needed
    Incomplete,
    Key(Key),
    /// A character that is not a navigation key
    Char(char),
    /// A complete sequence without a meaning here
    Unknown,
    /// Broken off by the escape at the end, which starts the next sequence
    Interrupted,
}

/// Parses the bytes of one key. It is called after each byte, so only the last
/// one can complete it.
fn parse(bytes: &[u8]) -> Parsed {
    match bytes {
        [] | [ESCAPE] | [ESCAPE, ESCAPE] => Parsed::Incomplete,
        [b'\r' | b'\n'] => Parsed::Key(Key::Enter),
        // The escape key is held down
        [ESCAPE, ESCAPE, ESCAPE] => Parsed::Key(Key::Escape),
        // Some terminals send an additional escape for the Alt key
        [ESCAPE, rest @ ..] if rest.starts_with(&[ESCAPE]) => parse(rest),
        // Function keys of the Linux console
        [ESCAPE, b'[', b'['] => Parsed::Incomplete,
        [ESCAPE, b'[', b'[', _] => Parsed::Unknown,
        // The enter key of the number block
        [ESCAPE, b'O', b'M'] => Parsed::Key(Key::Enter),
        [ESCAPE, b'[' | b'O', rest @ ..] => parse_control(rest),
        // Answers of the terminal, such as its colours
        [ESCAPE, b']' | b'P' | b'X' | b'^' | b'_', rest @ ..] => match rest {
            [.., 0x07] | [.., ESCAPE, b'\\'] => Parsed::Unknown,
            _ => Parsed::Incomplete,
        },
        [ESCAPE, ..] => Parsed::Unknown,
        _ => parse_char(bytes),
    }
}

/// Parses the part of a control sequence after its two first bytes.
fn parse_control(bytes: &[u8]) -> Parsed {
    let Some((last, parameters)) = bytes.split_last() else {
        return Parsed::Incomplete;
    };
    // Further parameters are modifiers
    let is_plain = parameters
        .iter()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b';' | b':'));
    let number = parameters.split(|byte| *byte == b';').next();
    match last {
        0x20..=0x3f => Parsed::Incomplete,
        b'A' if is_plain => Parsed::Key(Key::Up),
        b'B' if is_plain => Parsed::Key(Key::Down),
        b'C' if is_plain => Parsed::Key(Key::Right),
        b'D' if is_plain => Parsed::Key(Key::Left),
        b'~' if is_plain && number == Some(b"5") => Parsed::Key(Key::PageUp),
        b'~' if is_plain && number == Some(b"6") => Parsed::Key(Key::PageDown),
        &ESCAPE => Parsed::Interrupted,
        _ => Parsed::Unknown,
    }
}

fn parse_char(bytes: &[u8]) -> Parsed {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.chars().next().map_or(Parsed::Unknown, Parsed::Char),
        Err(error) if error.error_len().is_none() => Parsed::Incomplete,
        Err(_) if bytes.ends_with(&[ESCAPE]) => Parsed::Interrupted,
        Err(_) => Parsed::Unknown,
    }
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
    use nix::unistd::{getppid, tcsetpgrp};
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
    async fn keys(fixture: &mut KeyListener) -> [Option<Key>; 2] {
        fixture.poll();
        ready(&fixture.tty);
        let first = timeout(Duration::from_millis(500), fixture.next_key()).await;
        ready(&fixture.tty);
        let second = timeout(Duration::from_secs(10), fixture.next_key()).await;
        [first.ok(), second.ok()]
    }

    /// Creates a listener with navigation that already has the terminal.
    fn navigation(messages: Option<MessageQueue>, is_any_key: bool) -> KeyListener {
        let mut fixture = KeyListener::new(messages, is_any_key, || {}).unwrap();
        fixture.set_navigation(true);
        fixture.poll();
        fixture
    }

    /// Asks for keys once and returns all keys until nothing happens
    async fn all_keys(fixture: &mut KeyListener) -> Vec<Key> {
        ready(&fixture.tty);
        let mut keys = Vec::new();
        let mut wait = Duration::from_secs(10);
        while let Ok(key) = timeout(wait, fixture.next_key()).await {
            keys.push(key);
            wait = Duration::from_millis(500);
        }
        keys
    }

    /// Parses the bytes as they arrive and returns the results that are not
    /// incomplete
    fn parse_all(bytes: &[u8]) -> Vec<Parsed> {
        (1..=bytes.len())
            .filter_map(|length| bytes.get(..length))
            .map(parse)
            .filter(|parsed| *parsed != Parsed::Incomplete)
            .collect()
    }

    #[test]
    fn test_parse_keys() {
        let fixture: [(&[u8], Key); 19] = [
            (b"\r", Key::Enter),
            (b"\n", Key::Enter),
            (b"\x1bOM", Key::Enter),
            (b"\x1b[A", Key::Up),
            (b"\x1b[B", Key::Down),
            (b"\x1b[C", Key::Right),
            (b"\x1b[D", Key::Left),
            (b"\x1bOA", Key::Up),
            (b"\x1bOB", Key::Down),
            (b"\x1bOC", Key::Right),
            (b"\x1bOD", Key::Left),
            (b"\x1b[1;5A", Key::Up),
            (b"\x1b[1;2:1D", Key::Left),
            (b"\x1bO5B", Key::Down),
            (b"\x1b\x1b[C", Key::Right),
            (b"\x1b[5~", Key::PageUp),
            (b"\x1b[6~", Key::PageDown),
            (b"\x1b[6;3~", Key::PageDown),
            (b"\x1b\x1b\x1b", Key::Escape),
        ];

        let actual = fixture.map(|(bytes, _)| parse_all(bytes));

        let expected = fixture.map(|(_, key)| vec![Parsed::Key(key)]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_unknown_sequences_as_a_whole() {
        let fixture: [&[u8]; 14] = [
            b"\x1bx",
            b"\x1b[H",
            b"\x1b[3~",
            b"\x1b[15~",
            b"\x1b[55~",
            b"\x1b[200~",
            b"\x1b[201~",
            b"\x1b[[A",
            b"\x1bOP",
            b"\x1b[?1;2A",
            b"\x1b[<0;10;20M",
            b"\x1b]11;rgb:0000/0000/0000\x07",
            b"\x1b]11;rgb:0000/0000/0000\x1b\\",
            b"\x1bP1$r0m\x1b\\",
        ];

        let actual = fixture.map(parse_all);

        let expected = fixture.map(|_| vec![Parsed::Unknown]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_characters_and_broken_input() {
        let fixture: [&[u8]; 8] = [
            b"a",
            b"\t",
            "ż".as_bytes(),
            "😀".as_bytes(),
            b"\xff",
            b"\x1b[1\r",
            b"\x1b[1\x1b",
            b"\xc5\x1b",
        ];

        let actual = fixture.map(parse_all);

        let expected = [
            Parsed::Char('a'),
            Parsed::Char('\t'),
            Parsed::Char('ż'),
            Parsed::Char('😀'),
            Parsed::Unknown,
            Parsed::Unknown,
            Parsed::Interrupted,
            Parsed::Interrupted,
        ]
        .map(|parsed| vec![parsed]);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_only_a_colon_opens_the_input_in_a_shell() {
        if is_in_terminal() {
            let mut fixture = KeyListener::new(Some(MessageQueue::new()), false, || {}).unwrap();
            let actual = keys(&mut fixture).await;
            let expected = [None, Some(Key::Message(':'))];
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
    async fn test_tab_edits_and_does_not_open_the_input() {
        if is_in_terminal() {
            let messages = MessageQueue::new();
            let mut fixture = KeyListener::new(Some(messages.clone()), false, || {}).unwrap();
            fixture.poll();
            ready(&fixture.tty);
            let first = timeout(Duration::from_secs(5), fixture.next_key())
                .await
                .ok();
            fixture.set_navigation(true);
            ready(&fixture.tty);
            let second = timeout(Duration::from_secs(5), fixture.next_key())
                .await
                .ok();
            let actual = (first, second, messages.close_if_empty());
            let expected = (Some(Key::Edit), Some(Key::Edit), true);
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_tab_edits_and_does_not_open_the_input", &["\t", "\t"]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_any_character_opens_the_input_in_the_interactive_mode() {
        if is_in_terminal() {
            let mut fixture = KeyListener::new(Some(MessageQueue::new()), true, || {}).unwrap();
            let actual = keys(&mut fixture).await;
            let expected = [None, Some(Key::Message('ż'))];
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
            let mut fixture = KeyListener::new(Some(MessageQueue::new()), false, || {}).unwrap();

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
            let mut fixture = KeyListener::new(Some(messages.clone()), true, || {}).unwrap();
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

    #[tokio::test]
    async fn test_navigation_returns_each_key() {
        if is_in_terminal() {
            let mut fixture = navigation(None, false);
            let actual = all_keys(&mut fixture).await;
            let expected = [
                Key::Up,
                Key::Down,
                Key::Right,
                Key::Left,
                Key::Up,
                Key::Enter,
                Key::PageUp,
                Key::PageDown,
                Key::Escape,
            ];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_navigation_returns_each_key",
            &["\x1b[A\x1b[B\x1bOC\x1bOD\x1b[1;5A\r\x1b[5~\x1b[6~\x1b"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_split_sequence_is_one_key() {
        if is_in_terminal() {
            let mut fixture = navigation(Some(MessageQueue::new()), true);
            ready(&fixture.tty);
            while fixture.pending.is_empty() {
                assert_eq!(fixture.poll(), None);
            }
            // The rest is late only for the test
            fixture.pending_since = Instant::now() + Duration::from_secs(60);
            let actual = all_keys(&mut fixture).await;
            let expected = [Key::Up];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal("test_split_sequence_is_one_key", &["\x1b", "[A"]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_incomplete_sequence_is_dropped() {
        if is_in_terminal() {
            let mut fixture = navigation(Some(MessageQueue::new()), true);
            ready(&fixture.tty);
            let first = timeout(Duration::from_millis(500), fixture.next_key()).await;
            let actual = (first.ok(), all_keys(&mut fixture).await);
            let expected = (None, vec![Key::Down]);
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_incomplete_sequence_is_dropped",
            &["\x1b[1;", "\x1b[B"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_unknown_sequences_do_not_start_a_message() {
        if is_in_terminal() {
            let mut fixture = navigation(Some(MessageQueue::new()), true);
            let actual = all_keys(&mut fixture).await;
            let expected = [Key::Down];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_unknown_sequences_do_not_start_a_message",
            &["\x1b[15~\x1bx\x1b[[A\x1bOP\x1b]11;rgb:0/0/0\x07\x1b[200~\x1b[201~\x1b[B"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_paste_without_messages_is_dropped() {
        if is_in_terminal() {
            let mut fixture = navigation(None, true);
            let actual = all_keys(&mut fixture).await;
            let expected = [Key::Up];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_paste_without_messages_is_dropped",
            &["\x1b[200~some: text\nmore\n\x1b[201~\x1b[A"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_paste_starts_a_message_with_its_text() {
        if is_in_terminal() {
            let mut fixture = navigation(Some(MessageQueue::new()), true);
            ready(&fixture.tty);
            let key = timeout(Duration::from_secs(10), fixture.next_key()).await;
            let actual = (key.ok(), read_char(&fixture.tty));
            let expected = (Some(Key::Message('l')), Some('s'));
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_paste_starts_a_message_with_its_text",
            &["\x1b[200~ls\x1b[201~"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_navigation_and_messages_together() {
        if is_in_terminal() {
            let mut fixture = navigation(Some(MessageQueue::new()), false);
            ready(&fixture.tty);
            let first = timeout(Duration::from_secs(10), fixture.next_key()).await;
            let second = timeout(Duration::from_secs(10), fixture.next_key()).await;
            let rest = read_char(&fixture.tty);
            let is_closed = fixture.messages.as_ref().unwrap().close_if_empty();

            let actual = (first.ok(), second.ok(), rest, is_closed);
            let expected = (Some(Key::Up), Some(Key::Message(':')), Some('h'), false);
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_navigation_and_messages_together", &["text\x1b[A:hi"]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_navigation_goes_on_after_the_queue_is_closed() {
        if is_in_terminal() {
            let messages = MessageQueue::new();
            let mut fixture = navigation(Some(messages.clone()), true);
            let before = all_keys(&mut fixture).await;
            // The navigation key did not open the input
            let is_closed = messages.close_if_empty();
            let after = all_keys(&mut fixture).await;
            fixture.set_navigation(false);
            let at_the_end = all_keys(&mut fixture).await;
            let rest = read_char(&fixture.tty);

            let actual = (before, is_closed, after, at_the_end, rest);
            let expected = (vec![Key::Up], true, vec![Key::Down], vec![], Some('l'));
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_navigation_goes_on_after_the_queue_is_closed",
            &["\x1b[A", "text\x1b[B", "ls"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_text_stays_in_the_terminal_without_messages_and_navigation() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            let original = flags(&tty);
            let mut fixture = KeyListener::new(None, true, || {}).unwrap();
            fixture.poll();
            let before = flags(&tty);
            fixture.set_navigation(true);
            fixture.poll();
            let navigating = flags(&tty);
            fixture.set_navigation(false);
            let keys = all_keys(&mut fixture).await;
            let after = flags(&tty);

            let actual = (before, navigating, after, keys, read_char(&fixture.tty));
            let expected = (original, original - LINE_FLAGS, original, vec![], Some('l'));
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_text_stays_in_the_terminal_without_messages_and_navigation",
            &["ls\n"],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_hook_runs_before_each_release() {
        if is_in_terminal() {
            static STEPS: Mutex<Vec<(&str, LocalFlags)>> = Mutex::new(Vec::new());
            fn add(step: &'static str) {
                let tty = File::open("/dev/tty").unwrap();
                STEPS.lock().unwrap().push((step, flags(&tty)));
            }
            let original = flags(&File::open("/dev/tty").unwrap());
            let mut fixture = KeyListener::new(None, false, || {
                // The listener still has the terminal
                assert!(TerminalListener::try_new().is_none());
                add("hook");
            })
            .unwrap();
            fixture.set_navigation(true);
            fixture.poll();

            let question = async {
                let _user = TerminalUser::enter().await;
                add("question");
            };
            let answer = async {
                let key = timeout(Duration::from_secs(10), fixture.next_key()).await;
                assert_eq!(key.ok(), Some(Key::Wanted));
                fixture.release();
            };
            tokio::join!(question, answer);
            fixture.poll();
            fixture.set_navigation(false);
            add("off");
            fixture.set_navigation(true);
            fixture.poll();
            drop(fixture);
            add("dropped");

            let actual = STEPS.lock().unwrap().clone();
            let changed = original - LINE_FLAGS;
            let expected = [
                ("hook", changed),
                ("question", original),
                ("hook", changed),
                ("off", original),
                ("hook", changed),
                ("dropped", original),
            ];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal("test_hook_runs_before_each_release", &[]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_question_is_noticed_before_the_release() {
        if is_in_terminal() {
            let mut fixture = navigation(None, false);
            let before = (fixture.poll(), fixture.take_terminal());
            let user = tokio::spawn(TerminalUser::enter());
            tokio::task::yield_now().await;
            let waiting = (fixture.poll(), fixture.take_terminal());
            let is_kept = !user.is_finished();
            fixture.release();
            let user = user.await.unwrap();
            let used = (fixture.poll(), fixture.take_terminal());
            drop(user);
            let after = (fixture.poll(), fixture.take_terminal());

            let actual = (before, waiting, is_kept, used, after);
            let expected = (
                (None, true),
                (Some(Key::Wanted), false),
                true,
                (None, false),
                (None, true),
            );
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal("test_question_is_noticed_before_the_release", &[]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_restore_terminal_ends_the_changes_of_the_listener() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            let original = flags(&tty);
            let mut fixture = navigation(None, false);
            let listening = flags(&tty);
            std::thread::spawn(restore_terminal).join().unwrap();
            let restored = flags(&tty);
            fixture.poll();
            let polled = flags(&tty);
            // It works again after it has released the terminal
            fixture.set_navigation(false);
            fixture.set_navigation(true);
            fixture.poll();
            let again = flags(&tty);

            let actual = [listening, restored, polled, again];
            let changed = original - LINE_FLAGS;
            let expected = [changed, original, original, changed];
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_restore_terminal_ends_the_changes_of_the_listener",
            &[],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_restore_terminal_does_nothing_without_a_listener() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            drop(navigation(None, false));
            let mut mode = tcgetattr(&tty).unwrap();
            mode.local_flags.remove(LocalFlags::ECHO);
            tcsetattr(&tty, SetArg::TCSANOW, &mode).unwrap();
            restore_terminal();

            let actual = flags(&tty).contains(LocalFlags::ECHO);
            let expected = false;
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_restore_terminal_does_nothing_without_a_listener", &[]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_restore_terminal_does_nothing_in_the_background() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            let original = flags(&tty);
            let _fixture = navigation(None, false);
            // SAFETY: Only ignores the signal for the change of the job below
            unsafe { libc::signal(libc::SIGTTOU, libc::SIG_IGN) };
            tcsetpgrp(&tty, getppid()).unwrap();
            restore_terminal();
            let in_background = flags(&tty);
            tcsetpgrp(&tty, getpgrp()).unwrap();
            restore_terminal();
            let in_foreground = flags(&tty);

            let actual = [in_background, in_foreground];
            let expected = [original - LINE_FLAGS, original];
            assert_eq!(actual, expected);
            return;
        }

        let actual =
            run_in_terminal("test_restore_terminal_does_nothing_in_the_background", &[]).unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_restore_terminal_does_not_block_a_working_listener() {
        if is_in_terminal() {
            let tty = File::open("/dev/tty").unwrap();
            let original = flags(&tty);
            // Called in the middle of each release, and from a thread
            let mut fixture = KeyListener::new(None, false, restore_terminal).unwrap();
            let thread = std::thread::spawn(|| (0..2000).for_each(|_| restore_terminal()));
            while !thread.is_finished() {
                fixture.set_navigation(true);
                fixture.poll();
                fixture.set_navigation(false);
            }
            thread.join().unwrap();
            drop(fixture);

            let actual = flags(&tty);
            let expected = original;
            assert_eq!(actual, expected);
            return;
        }

        let actual = run_in_terminal(
            "test_restore_terminal_does_not_block_a_working_listener",
            &[],
        )
        .unwrap();

        let expected = "0";
        assert_eq!(actual, expected);
    }
}
