use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Moves to the start of the row and erases from there to the end of the
/// screen, so that the status row and rows wrapped by the terminal go too.
const CLEAR_ROWS: &str = "\r\x1b[J";

/// Asks the terminal to show the output that follows only at `END_FRAME`
/// (synchronized output, private mode 2026).
const BEGIN_FRAME: &str = "\x1b[?2026h";
const END_FRAME: &str = "\x1b[?2026l";

/// The screen of this process
static SCREEN: Screen = Screen::new();

#[derive(Debug)]
struct State {
    questions: usize,
    is_spinner_drawn: bool,
    /// Whether the terminal waits for `END_FRAME`
    is_frame_open: bool,
}

/// Keeps the spinner off the screen while a question is open. Its lock is held
/// only for one output, never while a question waits for the answer.
#[derive(Debug)]
pub struct Screen {
    state: Mutex<State>,
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen {
    /// Creates a screen without a spinner and without questions.
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                questions: 0,
                is_spinner_drawn: false,
                is_frame_open: false,
            }),
        }
    }

    /// Returns the screen that all spinners and questions of this process use.
    pub fn shared() -> &'static Self {
        &SCREEN
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Draws the rows of the spinner from the row of the cursor on, in place of
    /// those drawn before. Does nothing while a question is open.
    ///
    /// # Arguments
    ///
    /// * `is_synchronized` - Whether the terminal supports synchronized output.
    ///   It then shows the rows in one frame, together with the output since
    ///   `clear_spinner_for_output`
    /// * `rows` - Returns the rows, or nothing if the spinner must not draw any
    ///   more. No other output of the spinner happens in between
    /// * `write` - Writes the text to the terminal
    pub fn draw_spinner(
        &self,
        is_synchronized: bool,
        rows: impl FnOnce() -> Option<String>,
        write: impl FnOnce(&str),
    ) {
        let mut state = self.state();
        if state.questions > 0 {
            return;
        }
        let Some(rows) = rows() else { return };
        let is_frame_open = std::mem::take(&mut state.is_frame_open);
        let (begin, end) = match (is_synchronized, is_frame_open) {
            (_, true) => ("", END_FRAME),
            (true, false) => (BEGIN_FRAME, END_FRAME),
            (false, false) => ("", ""),
        };
        write(&format!("{begin}{CLEAR_ROWS}{rows}{end}"));
        state.is_spinner_drawn = true;
    }

    /// Erases the rows of the spinner, if there are any, and shows all output
    /// so far.
    ///
    /// # Arguments
    ///
    /// * `write` - Writes the text to the terminal
    pub fn clear_spinner(&self, write: impl FnOnce(&str)) {
        Self::clear(&mut self.state(), write);
    }

    /// Erases the rows of the spinner, if there are any, for output that is
    /// followed by `draw_spinner` or `clear_spinner`. A terminal with
    /// synchronized output shows nothing until then.
    ///
    /// # Arguments
    ///
    /// * `is_synchronized` - Whether the terminal supports synchronized output
    /// * `write` - Writes the text to the terminal
    pub fn clear_spinner_for_output(&self, is_synchronized: bool, write: impl FnOnce(&str)) {
        let mut state = self.state();
        if !is_synchronized {
            Self::clear(&mut state, write);
        } else if std::mem::take(&mut state.is_spinner_drawn) {
            write(&format!("{BEGIN_FRAME}{CLEAR_ROWS}"));
            state.is_frame_open = true;
        }
    }

    fn clear(state: &mut State, write: impl FnOnce(&str)) {
        let is_drawn = std::mem::take(&mut state.is_spinner_drawn);
        let is_frame_open = std::mem::take(&mut state.is_frame_open);
        // Drawing ends the frame, so never both
        if is_drawn {
            write(CLEAR_ROWS);
        } else if is_frame_open {
            write(END_FRAME);
        }
    }

    /// Erases the spinner and keeps it off the screen until the returned guard
    /// is dropped.
    pub fn open_question(&'static self) -> OpenQuestion {
        self.open_question_with(|text| {
            let mut stderr = io::stderr();
            let _ = stderr.write_all(text.as_bytes());
            let _ = stderr.flush();
        })
    }

    fn open_question_with(&'static self, write: impl FnOnce(&str)) -> OpenQuestion {
        let mut state = self.state();
        Self::clear(&mut state, write);
        state.questions += 1;
        OpenQuestion(self)
    }
}

/// A question on the screen, until it is dropped.
#[derive(Debug)]
pub struct OpenQuestion(&'static Screen);

impl Drop for OpenQuestion {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.questions = state.questions.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_spinner_is_erased_once_and_stays_away_until_all_questions_close() {
        static FIXTURE: Screen = Screen::new();
        let mut actual = Vec::new();
        let draw = |output: &mut Vec<String>, rows: &str| {
            FIXTURE.draw_spinner(false, || Some(rows.into()), |text| output.push(text.into()));
        };

        draw(&mut actual, "first");
        draw(&mut actual, "second");
        let question = FIXTURE.open_question_with(|text| actual.push(text.into()));
        let other = FIXTURE.open_question_with(|text| actual.push(text.into()));
        draw(&mut actual, "covers both");
        drop(question);
        draw(&mut actual, "covers one");
        FIXTURE.clear_spinner(|text| actual.push(text.into()));
        drop(other);
        draw(&mut actual, "third");

        let expected = [
            "\r\x1b[Jfirst",
            "\r\x1b[Jsecond",
            "\r\x1b[J",
            "\r\x1b[Jthird",
        ]
        .map(String::from);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_outputs_and_the_next_spinner_are_one_frame() {
        let fixture = Screen::new();
        let mut actual = String::new();
        let draw = |output: &mut String, rows: &str| {
            fixture.draw_spinner(true, || Some(rows.into()), |text| *output += text);
        };

        draw(&mut actual, "first");
        for line in ["one\n", "two\n"] {
            fixture.clear_spinner_for_output(true, |text| actual += text);
            actual += line;
        }
        draw(&mut actual, "second");
        fixture.clear_spinner(|text| actual += text);

        let expected = [
            "\x1b[?2026h\r\x1b[Jfirst\x1b[?2026l",
            "\x1b[?2026h\r\x1b[Jone\ntwo\n\r\x1b[Jsecond\x1b[?2026l",
            "\r\x1b[J",
        ]
        .concat();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clearing_and_a_question_end_an_open_frame() {
        static FIXTURE: Screen = Screen::new();
        let mut actual = Vec::new();
        let open_frame = || {
            FIXTURE.draw_spinner(true, || Some("rows".into()), |_| {});
            FIXTURE.clear_spinner_for_output(true, |_| {});
        };

        open_frame();
        FIXTURE.clear_spinner(|text| actual.push(text.to_string()));
        open_frame();
        let question = FIXTURE.open_question_with(|text| actual.push(text.to_string()));
        FIXTURE.clear_spinner_for_output(true, |text| actual.push(text.to_string()));
        drop(question);

        let expected = vec!["\x1b[?2026l".to_string(); 2];
        assert_eq!(actual, expected);
    }
}
