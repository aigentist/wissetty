use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// How long `close` waits for a report that is being written
const CLOSE_TIMEOUT: Duration = Duration::from_millis(100);

/// The status of this process
static STATUS: ProgramStatus = ProgramStatus::new(write_to_stdout);

/// What an open question is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionKind {
    /// Whether an operation may run or a file is trusted
    Permission,
    /// Anything else, such as a question of the agent
    Question,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reports {
    Off,
    On,
    /// The program is being ended, so nothing may follow
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Working,
    Done,
    Failed,
    Interrupted,
}

#[derive(Debug)]
struct State {
    reports: Reports,
    turn: Option<Turn>,
    question: Option<QuestionKind>,
    is_session: bool,
    /// The report that the terminal shows
    last: Option<&'static str>,
}

impl State {
    /// Returns the report for the state. A question counts only while a turn
    /// works.
    fn report(&self) -> Option<&'static str> {
        Some(match (self.turn?, self.question) {
            (Turn::Working, None) => "state=working",
            (Turn::Working, Some(QuestionKind::Permission)) => "state=blocked:kind=permission",
            (Turn::Working, Some(QuestionKind::Question)) => "state=blocked:kind=question",
            (Turn::Done, _) => "state=done",
            (Turn::Failed, _) => "state=error",
            (Turn::Interrupted, _) => "state=idle",
        })
    }
}

/// Reports to the terminal whether the agent works, waits for an answer or has
/// ended its turn, with the Program Status Protocol (OSC 7501).
///
/// Reports are off until `turn_on` is called, because other terminals may show
/// them as text. The state is followed also while they are off.
#[derive(Debug)]
pub struct ProgramStatus {
    state: Mutex<State>,
    write: fn(&str),
}

impl ProgramStatus {
    const fn new(write: fn(&str)) -> Self {
        Self {
            state: Mutex::new(State {
                reports: Reports::Off,
                turn: None,
                question: None,
                is_session: false,
                last: None,
            }),
            write,
        }
    }

    /// Returns the status of this process.
    pub fn shared() -> &'static Self {
        &STATUS
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state and sends its report, unless the terminal shows it
    /// already.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        let report = state.report();
        if state.reports == Reports::On && report != state.last {
            state.last = report;
            if let Some(report) = report {
                (self.write)(&sequence(report));
            }
        }
    }

    /// Turns the reports on. Does nothing after `close`.
    pub fn turn_on(&self) {
        self.update(|state| {
            if state.reports == Reports::Off {
                state.reports = Reports::On;
            }
        });
    }

    /// Reports that a turn works, until the returned guard is finished. If the
    /// guard is dropped before, the user has interrupted the turn.
    pub fn start_turn(&'static self) -> RunningTurn {
        self.update(|state| state.turn = Some(Turn::Working));
        RunningTurn(self)
    }

    /// Reports an error that prevented a turn.
    pub fn fail(&self) {
        self.update(|state| state.turn = Some(Turn::Failed));
    }

    /// Reports that a working turn waits for an answer, until the returned
    /// guard is dropped. Only one question can be open at a time.
    ///
    /// # Arguments
    ///
    /// * `kind` - What the question is about
    pub fn open_question(&'static self, kind: QuestionKind) -> BlockingQuestion {
        self.update(|state| state.question = Some(kind));
        BlockingQuestion(self)
    }

    /// Starts a session with several turns. When the returned guard is dropped,
    /// the terminal forgets the status.
    pub fn start_session(&'static self) -> Session {
        self.state().is_session = true;
        Session(self)
    }

    /// Sends the last report of a program that is being ended and turns the
    /// reports off. It can be called from a panic hook and from any thread: it
    /// waits only a short time for a report that another thread writes, and
    /// sends nothing then.
    ///
    /// # Arguments
    ///
    /// * `is_failed` - Whether an error ends the program, and not the user
    /// * `write` - Writes the text to the terminal. It must not wait for the
    ///   lock of stdout
    pub fn close(&self, is_failed: bool, write: impl FnOnce(&str)) {
        let start = Instant::now();
        let mut state = loop {
            match self.state.try_lock() {
                Ok(state) => break state,
                Err(TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(TryLockError::WouldBlock) if start.elapsed() > CLOSE_TIMEOUT => return,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        state.reports = Reports::Closed;
        // Without a report before, the reports were off or there was no turn
        if state.last.is_none() {
            return;
        }
        if state.is_session {
            write(&sequence("state=clear"));
        } else if state.turn == Some(Turn::Working) {
            let report = if is_failed {
                "state=error"
            } else {
                "state=idle"
            };
            write(&sequence(report));
        }
    }
}

/// Every report replaces the one before completely, so each names the program.
fn sequence(report: &str) -> String {
    format!("\x1b]7501;{report}:app=wissetty\x1b\\")
}

fn write_to_stdout(text: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// A turn that works, until it is finished or dropped.
#[must_use]
#[derive(Debug)]
pub struct RunningTurn(&'static ProgramStatus);

impl RunningTurn {
    /// Reports how the turn has ended.
    ///
    /// # Arguments
    ///
    /// * `is_done` - Whether it ended without an error
    pub fn finish(self, is_done: bool) {
        let turn = if is_done { Turn::Done } else { Turn::Failed };
        self.0.update(|state| state.turn = Some(turn));
    }
}

impl Drop for RunningTurn {
    fn drop(&mut self) {
        self.0.update(|state| {
            if state.turn == Some(Turn::Working) {
                state.turn = Some(Turn::Interrupted);
            }
        });
    }
}

/// A question that a turn waits for, until it is dropped.
#[must_use]
#[derive(Debug)]
pub struct BlockingQuestion(&'static ProgramStatus);

impl Drop for BlockingQuestion {
    fn drop(&mut self) {
        self.0.update(|state| state.question = None);
    }
}

/// A session with several turns, until it is dropped.
#[must_use]
#[derive(Debug)]
pub struct Session(&'static ProgramStatus);

impl Drop for Session {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.is_session = false;
        state.turn = None;
        if state.last.take().is_some() && state.reports == Reports::On {
            (self.0.write)(&sequence("state=clear"));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use pretty_assertions::assert_eq;

    use super::*;

    thread_local! {
        static WRITTEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn write(text: &str) {
        let report = text
            .strip_prefix("\u{1b}]7501;")
            .and_then(|text| text.strip_suffix(":app=wissetty\u{1b}\\"))
            .expect("Every report should name the program");
        WRITTEN.with_borrow_mut(|written| written.push(report.to_string()));
    }

    /// Returns the reports since the last call
    fn written() -> Vec<String> {
        WRITTEN.take()
    }

    fn fixture_off() -> &'static ProgramStatus {
        Box::leak(Box::new(ProgramStatus::new(write)))
    }

    fn fixture() -> &'static ProgramStatus {
        let fixture = fixture_off();
        fixture.turn_on();
        fixture
    }

    #[test]
    fn test_turn_with_questions() {
        let fixture = fixture();

        let turn = fixture.start_turn();
        drop(fixture.open_question(QuestionKind::Permission));
        drop(fixture.open_question(QuestionKind::Question));
        turn.finish(true);

        let actual = written();
        let expected = [
            "state=working",
            "state=blocked:kind=permission",
            "state=working",
            "state=blocked:kind=question",
            "state=working",
            "state=done",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failed_and_interrupted_turns() {
        let fixture = fixture();

        fixture.start_turn().finish(false);
        fixture.fail();
        drop(fixture.start_turn());

        let actual = written();
        let expected = [
            "state=working",
            "state=error",
            "state=working",
            "state=idle",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_continuation_repeats_no_report() {
        let fixture = fixture();

        let turn = fixture.start_turn();
        fixture.start_turn().finish(true);
        turn.finish(true);

        let actual = written();
        let expected = ["state=working", "state=done"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_outlives_its_turn() {
        let fixture = fixture();

        let turn = fixture.start_turn();
        let question = fixture.open_question(QuestionKind::Question);
        drop(turn);
        drop(question);

        let actual = written();
        let expected = ["state=working", "state=blocked:kind=question", "state=idle"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_question_without_a_working_turn_is_not_reported() {
        let fixture = fixture();

        drop(fixture.open_question(QuestionKind::Question));
        fixture.start_turn().finish(true);
        drop(fixture.open_question(QuestionKind::Permission));

        let actual = written();
        let expected = ["state=working", "state=done"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_session_ends_with_clear_after_a_report() {
        let fixture = fixture();

        drop(fixture.start_session());
        let session = fixture.start_session();
        fixture.start_turn().finish(true);
        drop(session);

        let actual = written();
        let expected = ["state=working", "state=done", "state=clear"];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_nothing_is_written_while_reports_are_off() {
        let fixture = fixture_off();

        let session = fixture.start_session();
        let turn = fixture.start_turn();
        drop(fixture.open_question(QuestionKind::Question));
        turn.finish(true);
        drop(session);
        fixture.fail();
        fixture.close(false, write);

        let actual = written();
        let expected: [&str; 0] = [];
        assert_eq!(actual, expected);
    }

    /// Returns what `close` and everything after it write
    fn close(is_session: bool, is_working: bool, is_failed: bool) -> Vec<String> {
        let fixture = fixture();
        let session = is_session.then(|| fixture.start_session());
        let mut turn = Some(fixture.start_turn());
        if !is_working && let Some(turn) = turn.take() {
            turn.finish(true);
        }
        written();
        fixture.close(is_failed, write);
        fixture.turn_on();
        drop(turn);
        drop(session);
        written()
    }

    #[test]
    fn test_close_sends_the_last_report() {
        let actual = [
            close(false, true, false),
            close(false, true, true),
            close(false, false, false),
            close(true, true, true),
            close(true, false, false),
        ];
        let expected = [
            vec!["state=idle"],
            vec!["state=error"],
            vec![],
            vec!["state=clear"],
            vec!["state=clear"],
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_close_does_not_wait_for_a_blocked_report() {
        let fixture = fixture();
        fixture.update(|state| state.turn = Some(Turn::Working));
        written();

        let blocked = fixture.state();
        fixture.close(false, write);
        drop(blocked);

        let actual = written();
        let expected: [&str; 0] = [];
        assert_eq!(actual, expected);
    }
}
