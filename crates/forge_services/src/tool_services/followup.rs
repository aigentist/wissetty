use std::fmt::{Display, Formatter};
use std::sync::Arc;

use forge_app::domain::AskUser;
use forge_app::utils::single_line;
use forge_app::{FollowUpService, UserAnswer, UserInfra};

/// Last row of every selection. It opens a text input.
const OWN_ANSWER: &str = "Type your own answer…";

/// A row in the selection of an answer.
#[derive(Clone)]
struct Choice {
    row: String,
    /// The answer for the model, or nothing if the user wants to type it
    answer: Option<String>,
}

impl Display for Choice {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.row)
    }
}

/// Returns the rows for the options of a question and for an own answer.
fn choices(input: AskUser) -> Vec<Choice> {
    let first_is_recommended = input.first_is_recommended;
    let options = input
        .options
        .into_iter()
        .enumerate()
        .map(|(index, option)| {
            let mut row = single_line(&option.label);
            if index == 0 && first_is_recommended {
                row.push_str(" (recommended)");
            }
            if let Some(description) = &option.description {
                row.push_str(" – ");
                row.push_str(&single_line(description));
            }
            Choice { row, answer: Some(option.label) }
        });
    let own_answer = Choice { row: OWN_ANSWER.to_string(), answer: None };
    options.chain([own_answer]).collect()
}

/// Use this tool when you encounter ambiguities, need clarification, or require
/// more details to proceed effectively. Use this tool judiciously to maintain a
/// balance between gathering necessary information and avoiding excessive
/// back-and-forth.
#[derive(Debug)]
pub struct ForgeFollowup<F> {
    infra: Arc<F>,
}

impl<F> ForgeFollowup<F> {
    pub fn new(infra: Arc<F>) -> Self {
        Self { infra }
    }
}

#[async_trait::async_trait]
impl<F: UserInfra> FollowUpService for ForgeFollowup<F> {
    async fn follow_up(
        &self,
        question: String,
        options: Vec<String>,
        multiple: Option<bool>,
    ) -> anyhow::Result<Option<String>> {
        let inquire = &self.infra;
        let result = match (options.is_empty(), multiple.unwrap_or_default()) {
            (true, _) => inquire.prompt_question(&question).await?,
            (false, true) => inquire
                .select_many(&question, options)
                .await?
                .map(|selected| {
                    format!(
                        "User selected {} option(s): {}",
                        selected.len(),
                        selected.join(", ")
                    )
                }),
            (false, false) => inquire
                .select_one(&question, options)
                .await?
                .map(|selected| format!("User selected: {selected}")),
        };

        Ok(result)
    }

    async fn ask_user(&self, input: AskUser) -> anyhow::Result<UserAnswer> {
        if !self.infra.can_prompt() {
            return Ok(UserAnswer::Unavailable);
        }

        let question = single_line(&input.question);
        let multiple = input.multiple;
        let choices = choices(input);
        let has_options = choices.len() > 1;
        let selected = if !has_options {
            Some(choices)
        } else if multiple {
            self.infra.select_many(&question, choices).await?
        } else {
            let selected = self.infra.select_one(&question, choices).await?;
            selected.map(|choice| vec![choice])
        };

        let mut answers = Vec::new();
        for choice in selected.unwrap_or_default() {
            let answer = match choice.answer {
                Some(answer) => Some(answer),
                None if has_options => self.infra.prompt_own_answer(&question).await?,
                None => self.infra.prompt_question(&question).await?,
            };
            match answer.filter(|answer| !answer.trim().is_empty()) {
                Some(answer) => answers.push(answer),
                None => return Ok(UserAnswer::Cancelled),
            }
        }

        if answers.is_empty() {
            return Ok(UserAnswer::Cancelled);
        }
        Ok(UserAnswer::Answered(answers.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use derive_setters::Setters;
    use forge_app::domain::AnswerOption;
    use pretty_assertions::assert_eq;

    use super::*;

    /// A user who selects the rows with the given indexes and types a text.
    #[derive(Default, Setters)]
    #[setters(strip_option, into)]
    struct MockUser {
        has_no_terminal: bool,
        selected: Option<Vec<usize>>,
        typed: Option<String>,
        /// All texts shown to the user
        #[setters(skip)]
        shown: Mutex<Vec<String>>,
    }

    impl MockUser {
        fn select<T: Clone + Display>(&self, message: &str, options: Vec<T>) -> Option<Vec<T>> {
            let mut shown = self.shown.lock().unwrap();
            shown.push(message.to_string());
            shown.extend(options.iter().map(ToString::to_string));
            let selected = self.selected.as_ref()?;
            Some(selected.iter().map(|i| options[*i].clone()).collect())
        }
    }

    #[async_trait::async_trait]
    impl UserInfra for MockUser {
        fn can_prompt(&self) -> bool {
            !self.has_no_terminal
        }

        async fn prompt_question(&self, question: &str) -> anyhow::Result<Option<String>> {
            self.shown.lock().unwrap().push(question.to_string());
            Ok(self.typed.clone())
        }

        async fn select_one<T: Clone + Display + Send + 'static>(
            &self,
            message: &str,
            options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            Ok(self
                .select(message, options)
                .and_then(|rows| rows.into_iter().next()))
        }

        async fn select_one_with_details<T: Clone + Display + Send + 'static>(
            &self,
            _message: &str,
            _details: &str,
            _options: Vec<T>,
        ) -> anyhow::Result<Option<T>> {
            unimplemented!()
        }

        async fn select_many<T: Display + Clone + Send + 'static>(
            &self,
            message: &str,
            options: Vec<T>,
        ) -> anyhow::Result<Option<Vec<T>>> {
            Ok(self.select(message, options))
        }
    }

    fn question() -> AskUser {
        AskUser::default()
            .question("Which database?")
            .options(vec![
                AnswerOption::new("SQLite").description("One file, no server"),
                AnswerOption::new("Postgres"),
            ])
            .first_is_recommended(true)
    }

    async fn ask(user: MockUser, input: AskUser) -> (UserAnswer, Vec<String>) {
        let user = Arc::new(user);
        let answer = ForgeFollowup::new(user.clone())
            .ask_user(input)
            .await
            .unwrap();
        let shown = user.shown.lock().unwrap().clone();
        (answer, shown)
    }

    fn answered(answer: &str) -> UserAnswer {
        UserAnswer::Answered(answer.to_string())
    }

    #[tokio::test]
    async fn test_ask_user_shows_the_options_and_returns_the_label() {
        let fixture = MockUser::default().selected(vec![0]);

        let actual = ask(fixture, question()).await;

        let expected = (
            answered("SQLite"),
            vec![
                "Which database?".to_string(),
                "SQLite (recommended) – One file, no server".to_string(),
                "Postgres".to_string(),
                "Type your own answer…".to_string(),
            ],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_ask_user_escapes_what_it_shows_but_not_the_answer() {
        let fixture = MockUser::default().selected(vec![0]);
        let input = AskUser::default()
            .question("Which\none?")
            .options(vec![AnswerOption::new("A\u{1b}[2J").description("x\ny")]);

        let actual = ask(fixture, input).await;

        let expected = (
            answered("A\u{1b}[2J"),
            vec![
                "Which one?".to_string(),
                "A\\u{1b}[2J – x y".to_string(),
                "Type your own answer…".to_string(),
            ],
        );
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_ask_user_returns_what_the_user_chose_or_typed() {
        let user = MockUser::default;
        let many = || question().multiple(true);
        let open = || AskUser::default().question("Which name?");
        let fixture = [
            (user().selected(vec![2]).typed("MySQL"), question()),
            (user().selected(vec![0, 1]), many()),
            (user().selected(vec![1, 2]).typed("MySQL"), many()),
            (user().typed("wissetty"), open()),
        ];

        let mut actual = Vec::new();
        for (user, input) in fixture {
            actual.push(ask(user, input).await.0);
        }

        let expected = vec![
            answered("MySQL"),
            answered("SQLite, Postgres"),
            answered("Postgres, MySQL"),
            answered("wissetty"),
        ];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_ask_user_without_an_answer_is_cancelled() {
        let user = MockUser::default;
        let many = || question().multiple(true);
        let fixture = [
            (user(), question()),
            (user(), many()),
            (user().selected(vec![]), many()),
            (user().selected(vec![0, 2]), many()),
            (user().selected(vec![2]).typed(" "), question()),
            (user(), AskUser::default().question("Which name?")),
        ];

        let mut actual = Vec::new();
        for (user, input) in fixture {
            actual.push(ask(user, input).await.0);
        }

        let expected = vec![UserAnswer::Cancelled; 6];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_ask_user_shows_nothing_without_a_terminal() {
        let fixture = MockUser::default().has_no_terminal(true);

        let actual = ask(fixture, question()).await;

        let expected = (UserAnswer::Unavailable, vec![]);
        assert_eq!(actual, expected);
    }
}
