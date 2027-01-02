use std::io::IsTerminal;
use std::sync::Arc;

use anyhow::Result;
use forge_app::UserInfra;
use forge_domain::{PermissionQuestion, PolicyPermission};
use forge_select::{ForgeWidget, Notification, ProgramStatus, QuestionKind, Screen, TerminalUser};
use strum::IntoEnumIterator;
use tokio::sync::Mutex;

pub struct ForgeInquire {
    /// Held while a prompt is on the screen, so that agents working in parallel
    /// ask one after another.
    active: Arc<Mutex<()>>,
    has_notifications: bool,
}

impl ForgeInquire {
    /// Creates the prompts of the terminal.
    ///
    /// # Arguments
    ///
    /// * `has_notifications` - Whether the user is notified about each question
    pub fn new(has_notifications: bool) -> Self {
        Self { active: Default::default(), has_notifications }
    }

    async fn prompt<T, F>(&self, kind: QuestionKind, f: F) -> Result<Option<T>>
    where
        F: FnOnce() -> Result<Option<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.show(kind, self.has_notifications, f).await
    }

    async fn show<T, F>(&self, kind: QuestionKind, is_notified: bool, f: F) -> Result<Option<T>>
    where
        F: FnOnce() -> Result<Option<T>> + Send + 'static,
        T: Send + 'static,
    {
        let active = self.active.clone().lock_owned().await;
        let terminal_user = TerminalUser::enter().await;
        if is_notified {
            Notification::Waiting.send().await;
        }
        tokio::task::spawn_blocking(move || {
            // The guards belong to the blocking task: if the caller is
            // cancelled, the prompt stays on the screen until it is answered.
            let _guards = (terminal_user, active);
            let _question = Screen::shared().open_question();
            let _status = ProgramStatus::shared().open_question(kind);
            f()
        })
        .await?
    }

    async fn select<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        kind: QuestionKind,
        message: &str,
        options: Vec<T>,
    ) -> Result<Option<T>> {
        if options.is_empty() {
            return Ok(None);
        }

        let message = message.to_string();
        self.prompt(kind, move || {
            ForgeWidget::select(&message, options)
                .with_preview_if_cut()
                .prompt()
        })
        .await
    }
}

#[async_trait::async_trait]
impl UserInfra for ForgeInquire {
    fn can_prompt(&self) -> bool {
        // The selection draws on stderr, the text input uses stdin and stdout
        std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && std::io::stderr().is_terminal()
    }

    async fn prompt_question(&self, question: &str) -> Result<Option<String>> {
        let question = question.to_string();
        self.prompt(QuestionKind::Question, move || {
            ForgeWidget::input(&question).allow_empty(true).prompt()
        })
        .await
    }

    async fn prompt_own_answer(&self, question: &str) -> Result<Option<String>> {
        let question = question.to_string();
        self.show(QuestionKind::Question, false, move || {
            ForgeWidget::input(&question).allow_empty(true).prompt()
        })
        .await
    }

    async fn select_one<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> Result<Option<T>> {
        self.select(QuestionKind::Question, message, options).await
    }

    async fn confirm_permission(
        &self,
        question: PermissionQuestion,
    ) -> Result<Option<PolicyPermission>> {
        let options = PolicyPermission::iter().collect();
        self.select(QuestionKind::Permission, &question.message, options)
            .await
    }

    async fn select_one_with_details<T: Clone + std::fmt::Display + Send + 'static>(
        &self,
        message: &str,
        details: &str,
        options: Vec<T>,
    ) -> Result<Option<T>> {
        let message = message.to_string();
        let details = details.to_string();
        let last = options.len().saturating_sub(1);
        // Only hooks and MCP files ask this way whether they are trusted
        self.prompt(QuestionKind::Permission, move || {
            ForgeWidget::select(&message, options)
                .with_details(details)
                .with_starting_cursor(last)
                .prompt()
        })
        .await
    }

    async fn select_many<T: std::fmt::Display + Clone + Send + 'static>(
        &self,
        message: &str,
        options: Vec<T>,
    ) -> Result<Option<Vec<T>>> {
        if options.is_empty() {
            return Ok(None);
        }

        let message = message.to_string();
        self.prompt(QuestionKind::Question, move || {
            ForgeWidget::multi_select(&message, options)
                .with_preview_if_cut()
                .prompt()
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    use pretty_assertions::assert_eq;

    use super::*;

    /// Records when a prompt with the given name opens and closes.
    fn prompt_fixture(
        events: &Arc<StdMutex<Vec<String>>>,
        name: &'static str,
    ) -> impl FnOnce() -> Result<Option<()>> + Send + 'static {
        let events = events.clone();
        move || {
            events.lock().unwrap().push(format!("{name} opened"));
            std::thread::sleep(Duration::from_millis(50));
            events.lock().unwrap().push(format!("{name} closed"));
            Ok(Some(()))
        }
    }

    #[tokio::test]
    async fn test_concurrent_prompts_are_shown_one_after_another() {
        let fixture = ForgeInquire::new(false);
        let events = Arc::new(StdMutex::new(Vec::new()));

        let (first, second) = tokio::join!(
            fixture.prompt(QuestionKind::Question, prompt_fixture(&events, "first")),
            fixture.prompt(QuestionKind::Question, prompt_fixture(&events, "second")),
        );
        first.unwrap();
        second.unwrap();

        let actual = events.lock().unwrap().clone();
        let expected = vec![
            "first opened",
            "first closed",
            "second opened",
            "second closed",
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_spinner_cannot_draw_during_a_prompt() {
        let fixture = ForgeInquire::new(false);

        let actual = fixture
            .prompt(QuestionKind::Question, || {
                let mut output = String::new();
                Screen::shared().draw_spinner(
                    false,
                    || Some("spinner".into()),
                    |text| output += text,
                );
                Ok(Some(output))
            })
            .await
            .unwrap();

        let expected = Some(String::new());
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_cancelled_prompt_blocks_the_next_one_until_it_closes() {
        let fixture = ForgeInquire::new(false);
        let events = Arc::new(StdMutex::new(Vec::new()));

        let first = tokio::time::timeout(
            Duration::from_millis(10),
            fixture.prompt(QuestionKind::Question, prompt_fixture(&events, "first")),
        )
        .await;
        assert!(first.is_err());
        fixture
            .prompt(QuestionKind::Question, prompt_fixture(&events, "second"))
            .await
            .unwrap();

        let actual = events.lock().unwrap().clone();
        let expected = vec![
            "first opened",
            "first closed",
            "second opened",
            "second closed",
        ];
        assert_eq!(actual, expected);
    }
}
