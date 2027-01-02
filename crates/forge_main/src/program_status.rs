//! Asks the terminal whether it shows the status of programs, and turns the
//! reports on.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use forge_api::end_on_signals;
use forge_select::ProgramStatus;
use nix::libc;

use crate::clean_up_terminal;
use crate::key_listener::is_foreground;
use crate::terminal_query::Connection;

const QUERY: &str = "\x1b]7501;?\x1b\\";

/// Finds out whether the terminal shows the status of programs.
#[derive(Default)]
pub struct StatusSupport {
    is_asked: bool,
}

impl StatusSupport {
    /// Turns the reports on if the terminal shows them. It is asked only once.
    ///
    /// If typed text waits, it stays there and the terminal is asked at the
    /// next call. No prompt and no key listener may use the terminal.
    ///
    /// # Arguments
    ///
    /// * `is_interrupt_handled` - Whether SIGINT ends the program from now on.
    ///   Must be false if other code reacts to Ctrl+C.
    pub async fn ask(&mut self, is_interrupt_handled: bool) {
        // The query goes to the terminal of this program, so stdout must be the
        // same one
        if self.is_asked
            || !is_foreground(std::io::stdout())
            || !understands_sequences(std::env::var_os("TERM").as_deref())
        {
            return;
        }
        // A signal during the query must not leave a terminal without echo
        end_on_signals(is_interrupt_handled, clean_up_terminal);
        // Ctrl+C must not open the next prompt while this still reads the keys
        // and changes the terminal, so the task cannot be cancelled here
        match tokio::task::block_in_place(ask_terminal) {
            Ok(None) => {}
            Ok(Some(is_supported)) => {
                self.is_asked = true;
                if is_supported {
                    ProgramStatus::shared().turn_on();
                }
            }
            Err(error) => {
                self.is_asked = true;
                tracing::debug!(error = %error, "The terminal could not be asked for the status");
            }
        }
    }
}

/// Returns whether the terminal shows the status, or nothing if typed text
/// waits.
fn ask_terminal() -> anyhow::Result<Option<bool>> {
    let connection = Connection::open()?;
    if connection.has_typed_text()? {
        return Ok(None);
    }
    Ok(Some(is_supported(&connection.ask(QUERY)?)))
}

/// Checks the type of the terminal. The excluded ones may print the query.
fn understands_sequences(term: Option<&OsStr>) -> bool {
    term.is_some_and(|term| !term.is_empty() && term != "dumb" && term != "linux")
}

/// Checks whether the answer has a reply to the query. It ends at the device
/// attributes, so the reply came before them.
fn is_supported(answer: &str) -> bool {
    answer
        .split("\x1b]7501;?")
        .skip(1)
        .any(|rest| rest.starts_with([':', '\x07', '\x1b']))
}

/// Sends the last status when the program is being ended. It can be called from
/// a panic hook and from any thread.
///
/// # Arguments
///
/// * `is_failed` - Whether an error ends the program, and not the user
pub fn close_status(is_failed: bool) {
    ProgramStatus::shared().close(is_failed, |text| {
        // Another thread can hold the lock of stdout, and a terminal that was
        // stopped with Ctrl+S takes no text
        let tty = File::options()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/tty");
        if let Ok(mut tty) = tty {
            let _ = tty.write_all(text.as_bytes());
        }
    });
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_replies_of_terminals() {
        let actual = [
            "\u{1b}]7501;?\u{1b}\\\u{1b}[?62;c",
            "\u{1b}]7501;?\u{7}\u{1b}[?62;c",
            "\u{1b}]7501;?:states=working,done:kinds=permission\u{1b}\\\u{1b}[?62;c",
            "x\u{1b}]7501;?\u{1b}\\",
            "\u{1b}[?62;c",
            "\u{1b}]7501;?",
            "\u{1b}]7501;state=working\u{1b}\\\u{1b}[?62;c",
            "",
        ]
        .map(is_supported);
        let expected = [true, true, true, true, false, false, false, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_terminals_that_may_print_the_query_are_not_asked() {
        let actual = [
            Some("xterm-kitty"),
            Some("tmux-256color"),
            Some("dumb"),
            Some("linux"),
            Some(""),
            None,
        ]
        .map(|term| understands_sequences(term.map(OsStr::new)));
        let expected = [true, true, false, false, false, false];
        assert_eq!(actual, expected);
    }
}
