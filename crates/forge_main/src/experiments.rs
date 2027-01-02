use forge_config::ForgeConfig;
use forge_domain::{EndedExperiment, Experiment, ExperimentEnd};
use forge_select::SelectRow;
use strum::IntoEnumIterator;

/// Returns one row for each experiment, with those that ended at the end. The
/// raw value of a row is the setting, or the name of an ended experiment.
///
/// # Arguments
///
/// * `config` - The configuration in effect
/// * `variable` - Returns the environment variable that sets an experiment
/// * `ended` - Experiments that are permanent or removed
pub fn experiment_rows(
    config: &ForgeConfig,
    variable: impl Fn(Experiment) -> Option<String>,
    ended: &[EndedExperiment],
) -> Vec<SelectRow> {
    let active = Experiment::iter().map(|experiment| {
        let state = if config.is_experiment_on(experiment) {
            "[on]"
        } else {
            "[off]"
        };
        let mut text = experiment.description().to_string();
        if let Some(variable) = variable(experiment) {
            text.push_str(&format!(" (set by {variable})"));
        }
        (experiment.setting(), state, experiment.name(), text)
    });
    let ended = ended.iter().map(|experiment| {
        let version = experiment.version;
        let (state, text) = match experiment.end {
            ExperimentEnd::BuiltIn => ("[built in]", format!("Always on since {version}")),
            ExperimentEnd::Removed { reason } => {
                ("[removed]", format!("Removed in {version}: {reason}"))
            }
        };
        (experiment.name, state, experiment.name, text)
    });

    let entries: Vec<_> = active.chain(ended).collect();
    let state_width = entries.iter().map(|entry| entry.1.len()).max().unwrap_or(0);
    let name_width = entries.iter().map(|entry| entry.2.len()).max().unwrap_or(0);
    entries
        .into_iter()
        .map(|(raw, state, name, text)| {
            let display = format!("{state:state_width$}  {name:name_width$}  {text}");
            SelectRow::new(raw, display.clone()).search(display)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn displays(rows: Vec<SelectRow>) -> Vec<String> {
        rows.into_iter().map(|row| row.display).collect()
    }

    #[test]
    fn test_rows_show_the_state_and_the_variable() {
        let fixture = ForgeConfig::default().ask_user(true);

        let actual = experiment_rows(
            &fixture,
            |experiment| {
                (experiment == Experiment::AskUser).then(|| "WISSETTY_ASK_USER".to_string())
            },
            &[],
        );

        let expected = vec![
            "[off]  Forks                           Subagents that know the conversation so far",
            "[on]   Questions during the work       The agent asks you a question and continues with your answer (set by WISSETTY_ASK_USER)",
            "[off]  Messages while the agent works  You write to the agent without stopping it",
            "[off]  Messages during commands        You also write while a command runs, which then has no terminal",
            "[off]  Worktree for the agent          The agent works in its own git worktree when you ask for it",
            "[off]  Images in the terminal          Images of the conversation are shown in Kitty and Ghostty",
            "[off]  Agent view                      You see each subagent in a row and can watch it work",
            "[off]  Agent for editors               You use Wissetty in the chat of an editor that supports ACP",
            "[off]  Tool layout                     Clear headers for tools and agents, with their output below",
            "[off]  Images from the clipboard       Alt+V attaches the image of the clipboard to your message",
            "[off]  Follow-up prompts               After a prompt with \":.\" you write the next one until you press ESC",
            "[off]  Summary by the model            /compact also asks the model for decisions, findings and the next step",
            "[off]  Agent environments              Agents have their own skills and call only the agents you choose",
        ];
        assert_eq!(displays(actual), expected);
    }

    #[test]
    fn test_ended_experiments_come_last_with_version_and_note() {
        let fixture = [
            EndedExperiment { name: "Alpha", version: "1.3.0", end: ExperimentEnd::BuiltIn },
            EndedExperiment {
                name: "Beta",
                version: "1.4.0",
                end: ExperimentEnd::Removed { reason: "Nobody used it" },
            },
        ];

        let actual = experiment_rows(&ForgeConfig::default(), |_| None, &fixture);

        let expected = vec![
            "[off]       Forks                           Subagents that know the conversation so far",
            "[off]       Questions during the work       The agent asks you a question and continues with your answer",
            "[off]       Messages while the agent works  You write to the agent without stopping it",
            "[off]       Messages during commands        You also write while a command runs, which then has no terminal",
            "[off]       Worktree for the agent          The agent works in its own git worktree when you ask for it",
            "[off]       Images in the terminal          Images of the conversation are shown in Kitty and Ghostty",
            "[off]       Agent view                      You see each subagent in a row and can watch it work",
            "[off]       Agent for editors               You use Wissetty in the chat of an editor that supports ACP",
            "[off]       Tool layout                     Clear headers for tools and agents, with their output below",
            "[off]       Images from the clipboard       Alt+V attaches the image of the clipboard to your message",
            "[off]       Follow-up prompts               After a prompt with \":.\" you write the next one until you press ESC",
            "[off]       Summary by the model            /compact also asks the model for decisions, findings and the next step",
            "[off]       Agent environments              Agents have their own skills and call only the agents you choose",
            "[built in]  Alpha                           Always on since 1.3.0",
            "[removed]   Beta                            Removed in 1.4.0: Nobody used it",
        ];
        assert_eq!(displays(actual), expected);
    }
}
