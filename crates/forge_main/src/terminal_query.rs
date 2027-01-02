//! Asks the terminal of this program what it can do.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use nix::libc;
use nix::sys::termios::{LocalFlags, SpecialCharacterIndices};

use crate::key_listener::{change_settings, restore_settings};

const TIME_LIMIT: Duration = Duration::from_secs(1);

/// Terminal that does not show or wait for typed lines until this is dropped.
///
/// No key listener may be active meanwhile. `restore_terminal` restores the
/// settings earlier when a signal ends the program.
pub struct Connection {
    tty: Arc<File>,
    start: Instant,
}

impl Connection {
    /// Opens the terminal of this program, which must be its foreground job.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no terminal or it cannot be changed.
    pub fn open() -> anyhow::Result<Self> {
        let tty = Arc::new(File::options().read(true).write(true).open("/dev/tty")?);
        change_settings(&tty, |mode| {
            mode.local_flags
                .remove(LocalFlags::ICANON | LocalFlags::ECHO);
            // A read ends after a tenth of a second without an answer
            for (index, value) in [
                (SpecialCharacterIndices::VMIN, 0),
                (SpecialCharacterIndices::VTIME, 1),
            ] {
                if let Some(entry) = mode.control_chars.get_mut(index as usize) {
                    *entry = value;
                }
            }
        })?;
        Ok(Self { tty, start: Instant::now() })
    }

    /// Returns whether the user has typed something that nothing has read yet,
    /// also without Enter.
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal does not tell it.
    pub fn has_typed_text(&self) -> anyhow::Result<bool> {
        let mut count: libc::c_int = 0;
        // SAFETY: The call only writes to `count`, which lives longer
        let result = unsafe { libc::ioctl(self.tty.as_raw_fd(), libc::FIONREAD, &mut count) };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(count > 0)
    }

    /// Sends a query and returns all that arrives until the device attributes
    /// or the time limit, which all queries share. Text that follows the device
    /// attributes stays in the terminal.
    ///
    /// # Arguments
    ///
    /// * `query` - Sequence for the terminal. The query for the device
    ///   attributes is added to it
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be used.
    pub fn ask(&self, query: &str) -> anyhow::Result<String> {
        let mut tty = &*self.tty;
        tty.write_all(format!("{query}\x1b[c").as_bytes())?;
        let mut answer = Vec::new();
        let mut byte = [0];
        while self.start.elapsed() < TIME_LIMIT {
            if tty.read(&mut byte)? == 0 {
                continue;
            }
            answer.extend(byte);
            if byte == *b"c" && has_attributes(&answer.to_str_lossy()) {
                break;
            }
        }
        Ok(answer.to_str_lossy().into_owned())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        restore_settings();
    }
}

/// Checks whether an answer has the device attributes, which every terminal
/// sends
fn has_attributes(answer: &str) -> bool {
    answer.split("\x1b[?").skip(1).any(|rest| {
        rest.trim_start_matches(|char: char| char.is_ascii_digit() || char == ';')
            .starts_with('c')
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_device_attributes_end_an_answer() {
        let actual = [
            "\u{1b}P>|kitty(0.32.2)\u{1b}\\\u{1b}[?62;c",
            "x\u{1b}[A\u{1b}P>|tmux 3.4\u{1b}\\\u{1b}[?1;2;4c",
            "\u{1b}[?1;2c",
            "\u{1b}P>|kitty(0.3",
            "\u{1b}[?2026;2$y",
        ]
        .map(has_attributes);
        let expected = [true, true, true, false, false];
        assert_eq!(actual, expected);
    }
}
