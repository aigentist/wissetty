use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Moves to the start of the row and erases from there to the end of the
/// screen, so that the status row and rows wrapped by the terminal go too.
const CLEAR_ROWS: &str = "\r\x1b[J";

/// The screen of this process
static SCREEN: Screen = Screen::new();

#[derive(Debug)]
struct State {
    questions: usize,
    is_spinner_drawn: bool,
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
            state: Mutex::new(State { questions: 0, is_spinner_drawn: false }),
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
    /// * `rows` - Returns the rows, or nothing if the spinner must not draw any
    ///   more. No other output of the spinner happens in between
    /// * `write` - Writes the text to the terminal
    pub fn draw_spinner(&self, rows: impl FnOnce() -> Option<String>, write: impl FnOnce(&str)) {
        let mut state = self.state();
        if state.questions > 0 {
            return;
        }
        let Some(rows) = rows() else { return };
        write(&format!("{CLEAR_ROWS}{rows}"));
        state.is_spinner_drawn = true;
    }

    /// Erases the rows of the spinner, if there are any.
    ///
    /// # Arguments
    ///
    /// * `write` - Writes the text to the terminal
    pub fn clear_spinner(&self, write: impl FnOnce(&str)) {
        Self::clear(&mut self.state(), write);
    }

    fn clear(state: &mut State, write: impl FnOnce(&str)) {
        if std::mem::take(&mut state.is_spinner_drawn) {
            write(CLEAR_ROWS);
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
            FIXTURE.draw_spinner(|| Some(rows.into()), |text| output.push(text.into()));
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
}
