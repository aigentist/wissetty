use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};
use forge_api::ChatResponse;
use forge_domain::{ConsoleWriter, SubagentEvent, ThreadId, TitleFormat};

use crate::agent_threads::AgentThreads;
use crate::agent_view::{Outcome, View};
use crate::key::Key;
use crate::key_listener::KeyListener;
use crate::stream_renderer::SharedSpinner;

const HINT: &str = "↑/↓ and enter to open a subagent";

/// The rows of the subagents of one turn and the view of one of them.
///
/// The main screen is covered while the view is open or while a question or a
/// command uses the terminal. Nothing may be printed there meanwhile, so the
/// spinner is paused and the caller keeps the events of the main agent.
pub struct AgentPanel<P: ConsoleWriter + 'static> {
    spinner: SharedSpinner<P>,
    printer: Arc<P>,
    /// About the keys for messages, if the user can write one
    hint: Option<String>,
    threads: AgentThreads,
    view: Option<View<P>>,
    /// Others use the terminal
    is_suspended: bool,
    is_navigating: bool,
    /// Started subagents that the main screen does not show yet
    titles: Vec<TitleFormat>,
}

impl<P: ConsoleWriter + 'static> AgentPanel<P> {
    /// Creates a panel without subagents, which shows nothing.
    ///
    /// # Arguments
    ///
    /// * `spinner` - The spinner that shows the rows
    /// * `printer` - Where the view is drawn
    /// * `hint` - Text about the keys for messages, if there are any
    pub fn new(spinner: SharedSpinner<P>, printer: Arc<P>, hint: Option<String>) -> Self {
        Self {
            spinner,
            printer,
            hint,
            threads: AgentThreads::default(),
            view: None,
            is_suspended: false,
            is_navigating: false,
            titles: Vec::new(),
        }
    }

    /// Returns whether there are subagents, so that `refresh` has to be called
    /// regularly.
    pub fn is_active(&self) -> bool {
        !self.threads.is_empty()
    }

    /// Returns whether nothing may be printed on the main screen.
    pub fn is_covered(&self) -> bool {
        self.view.is_some() || self.is_suspended
    }

    /// Takes over an event of a subagent.
    ///
    /// # Arguments
    ///
    /// * `thread` - The subagent
    /// * `event` - What happened in it
    /// * `now` - The current time
    pub fn apply(&mut self, thread: ThreadId, event: SubagentEvent, now: DateTime<Utc>) {
        self.titles.extend(self.threads.apply(thread, event, now));
    }

    /// Returns the lines about started subagents, once the main screen can show
    /// them.
    pub fn take_titles(&mut self) -> Vec<TitleFormat> {
        if self.is_covered() {
            return Vec::new();
        }
        std::mem::take(&mut self.titles)
    }

    /// Turns on the navigation keys with the first subagent, and uncovers the
    /// main screen when the others have finished with the terminal.
    ///
    /// # Arguments
    ///
    /// * `listener` - The listener of the turn
    pub fn follow(&mut self, listener: &mut KeyListener) {
        if !self.is_active() {
            return;
        }
        if !self.is_navigating {
            self.is_navigating = true;
            listener.set_navigation(true);
            let hints: Vec<_> = self.hint.as_deref().into_iter().chain([HINT]).collect();
            self.spinner.set_hint(Some(hints.join(" · ")));
            if !listener.take_terminal() {
                self.suspend();
            }
        } else if self.is_suspended && listener.take_terminal() {
            self.is_suspended = false;
            if self.view.is_none() {
                self.spinner.resume();
            }
        }
    }

    /// Takes over a key. Returns the character that starts a message.
    ///
    /// # Arguments
    ///
    /// * `key` - The pressed key
    /// * `listener` - The listener that returned it
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be written
    pub fn press(&mut self, key: Key, listener: &mut KeyListener) -> Result<Option<char>> {
        if key == Key::Wanted {
            self.suspend();
            listener.release();
            return Ok(None);
        }
        // The listener can take the terminal back before the panel notices it
        self.follow(listener);
        self.navigate(key)
    }

    fn navigate(&mut self, key: Key) -> Result<Option<char>> {
        let mut message = None;
        if let Some(view) = &mut self.view {
            match view.handle_key(key, &mut self.threads) {
                Outcome::Stay => {}
                Outcome::Close => self.close_view(),
                Outcome::Message(key) => {
                    self.close_view();
                    message = Some(key);
                }
            }
        } else {
            match key {
                Key::Message(key) => message = Some(key),
                Key::Up => self.threads.select_up(),
                Key::Down => self.threads.select_down(),
                Key::Escape => self.threads.select(None),
                Key::Enter => self.open_view()?,
                Key::Left | Key::Right | Key::PageUp | Key::PageDown | Key::Wanted => {}
            }
        }
        self.refresh(Utc::now())?;
        Ok(message)
    }

    /// Draws the open view, or updates the rows.
    ///
    /// # Arguments
    ///
    /// * `now` - The current time
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal cannot be written
    pub fn refresh(&mut self, now: DateTime<Utc>) -> Result<()> {
        if let Some(view) = &mut self.view {
            view.draw(&self.threads, now)?;
        } else {
            let size = terminal_size::terminal_size()
                .map(|(width, height)| (width.0, height.0))
                .unwrap_or((80, 24));
            self.spinner.set_rows(self.threads.rows(size, now));
        }
        Ok(())
    }

    /// Prepares for an event of the main agent that the caller keeps until the
    /// main screen is no longer covered. Closes the view if the event needs the
    /// terminal, and otherwise lets a tool call go on.
    ///
    /// # Arguments
    ///
    /// * `event` - The event, or the error that ends the turn
    pub fn defer(&mut self, event: &Result<ChatResponse>) {
        match event {
            Ok(ChatResponse::ToolCallStart { tool_call, notifier })
                if !tool_call.requires_stdout() =>
            {
                notifier.notify_one()
            }
            Ok(ChatResponse::ToolCallStart { .. } | ChatResponse::Interrupt { .. }) | Err(_) => {
                self.close_view()
            }
            Ok(_) => {}
        }
    }

    /// Uncovers the main screen at the end of the turn.
    pub fn close(&mut self) {
        self.is_suspended = false;
        self.close_view();
    }

    /// Removes all subagents, because the turn goes on without a listener.
    pub fn clear(&mut self) {
        self.close();
        if self.is_active() {
            self.threads.clear();
            self.spinner.set_rows(Vec::new());
            self.spinner.set_hint(None);
        }
    }

    fn open_view(&mut self) -> Result<()> {
        if let Some(thread) = self.threads.selected() {
            self.spinner.pause();
            self.view = Some(View::open(self.printer.clone(), thread, self.hint.clone())?);
        }
        Ok(())
    }

    fn close_view(&mut self) {
        if let Some(view) = self.view.take() {
            view.close();
            if !self.is_suspended {
                self.spinner.resume();
            }
        }
    }

    fn suspend(&mut self) {
        self.is_suspended = true;
        self.close_view();
        self.spinner.pause();
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use forge_domain::{AgentId, InterruptionReason, ToolCallFull};
    use forge_spinner::SpinnerManager;
    use futures::FutureExt;
    use pretty_assertions::assert_eq;
    use tokio::sync::Notify;

    use super::*;

    struct NoPrinter;

    impl ConsoleWriter for NoPrinter {
        fn write(&self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn write_err(&self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&self) -> io::Result<()> {
            Ok(())
        }

        fn flush_err(&self) -> io::Result<()> {
            Ok(())
        }
    }

    impl AgentPanel<NoPrinter> {
        /// Creates a panel with one running subagent for each task.
        fn test(tasks: &[&str]) -> Self {
            let printer = Arc::new(NoPrinter);
            let spinner = SharedSpinner::new(SpinnerManager::new(printer.clone()));
            let mut panel = Self::new(spinner, printer, None);
            for task in tasks {
                panel.start(task);
            }
            panel
        }

        fn start(&mut self, task: &str) {
            let event = SubagentEvent::Started {
                parent: ThreadId::generate(),
                agent: AgentId::new("sage"),
                task: task.to_string(),
                is_fork: false,
            };
            self.apply(ThreadId::generate(), event, Utc::now());
        }

        /// Defers the call of a tool and returns whether it may go on.
        fn defer_call(&mut self, tool: &str) -> bool {
            let notifier = Arc::new(Notify::new());
            let tool_call = ToolCallFull::new(tool);
            self.defer(&Ok(ChatResponse::ToolCallStart {
                tool_call,
                notifier: notifier.clone(),
            }));
            notifier.notified().now_or_never().is_some()
        }
    }

    // The view uses the only alternate screen of the process, so everything
    // about an open view is in one test.
    #[test]
    fn test_view_covers_the_main_screen_until_the_terminal_is_needed() {
        let mut fixture = AgentPanel::test(&["one"]);
        let first = fixture.take_titles().len();
        let open = |fixture: &mut AgentPanel<NoPrinter>| {
            fixture.threads.select_down();
            fixture.navigate(Key::Enter).unwrap();
            fixture.is_covered()
        };

        let is_open = open(&mut fixture);
        fixture.start("two");
        let covered = fixture.take_titles().len();
        let search = (fixture.defer_call("fs_search"), fixture.is_covered());
        let shell = (fixture.defer_call("shell"), fixture.is_covered());
        let uncovered = fixture.take_titles().len();
        let is_open_again = open(&mut fixture);
        fixture.defer(&Ok(ChatResponse::Interrupt {
            reason: InterruptionReason::MaxRequestPerTurnLimitReached { limit: 1 },
        }));
        let interrupted = fixture.is_covered();
        open(&mut fixture);
        fixture.defer(&Err(anyhow::anyhow!("failed")));
        let failed = fixture.is_covered();
        open(&mut fixture);
        let message = (
            fixture.navigate(Key::Message('x')).unwrap(),
            fixture.is_covered(),
        );
        open(&mut fixture);
        let escape = (fixture.navigate(Key::Escape).unwrap(), fixture.is_covered());

        let actual = (
            (first, is_open, covered, uncovered, is_open_again),
            (search, shell),
            (interrupted, failed),
            (message, escape),
        );
        let expected = (
            (1, true, 0, 1, true),
            ((true, true), (false, false)),
            (false, false),
            ((Some('x'), false), (None, false)),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_titles_wait_while_others_use_the_terminal() {
        let mut fixture = AgentPanel::test(&["one"]);
        fixture.suspend();
        let suspended = (fixture.is_covered(), fixture.take_titles().len());
        fixture.close();
        let closed = (fixture.is_covered(), fixture.take_titles().len());

        let actual = [suspended, closed];
        let expected = [(true, 0), (false, 1)];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_enter_without_a_selection_opens_nothing() {
        let mut fixture = AgentPanel::test(&["one"]);
        let actual = (
            fixture.navigate(Key::Enter).unwrap(),
            fixture.navigate(Key::Message('x')).unwrap(),
            fixture.is_covered(),
        );
        let expected = (None, Some('x'), false);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_clear_removes_all_subagents() {
        let mut fixture = AgentPanel::test(&["one", "two"]);
        let before = fixture.is_active();
        fixture.clear();
        let actual = [before, fixture.is_active(), fixture.is_covered()];
        let expected = [true, false, false];
        assert_eq!(actual, expected);
    }
}
