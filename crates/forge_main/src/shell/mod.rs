//! Integration with interactive shells.
//!
//! Everything that differs between shells is described by [`ShellSpec`] and
//! the scripts it points to. Generating the plugin, running the embedded
//! scripts and editing the startup file are shared, so another shell needs a
//! [`Shell`] variant, a spec and its scripts.

mod detect;
pub(crate) mod paste;
mod plugin;
#[cfg(any(windows, feature = "powershell"))]
mod powershell;
mod rprompt;
mod script;
mod setup;
mod spec;
mod style;

pub use rprompt::{ShellRPrompt, nerd_font_enabled};
pub use setup::SetupOptions;
pub use spec::{Shell, ShellSpec};

/// Normalizes shell script content for cross-platform compatibility.
///
/// Strips carriage returns (`\r`) that appear when `include_str!` or
/// `include_dir!` embed files on Windows (where `git core.autocrlf=true`
/// converts LF to CRLF on checkout). Shells cannot parse `\r` in scripts.
pub(crate) fn normalize_script(content: &str) -> String {
    content.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(all(test, not(windows)))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::model::ForgeCommandManager;

    /// Reads the dispatcher of a shell.
    fn dispatcher_fixture(shell: Shell) -> String {
        let file = shell
            .spec()
            .plugin_lib
            .files()
            .find(|file| {
                file.path()
                    .file_stem()
                    .is_some_and(|stem| stem == "dispatcher")
            })
            .expect("The dispatcher should exist");
        normalize_script(file.contents_utf8().unwrap())
    }

    /// Lists the branches of every `case "$user_action"` in the dispatcher of a
    /// shell, each with the agent or the action it selects.
    ///
    /// # Arguments
    ///
    /// * `shell` - Shell whose dispatcher is read
    /// * `prefix` - Prefix of the action functions, which is left out
    fn dispatch_fixture(shell: Shell, prefix: &str) -> Vec<Vec<(String, String)>> {
        dispatcher_fixture(shell)
            .split("case \"$user_action\" in\n")
            .skip(1)
            .map(|block| {
                let (block, _) = block.split_once("\n    esac").unwrap();
                block
                    .split(";;")
                    .filter_map(|branch| branch.split_once(')'))
                    .map(|(names, body)| {
                        let target = body
                            .lines()
                            .map(str::trim)
                            .find_map(|line| {
                                line.strip_prefix("user_action=")
                                    .or_else(|| line.strip_prefix(prefix))
                            })
                            .expect("A branch should select an agent or an action");
                        (names.trim().to_string(), target.to_string())
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn test_dispatchers_know_the_same_commands() {
        let actual = dispatch_fixture(Shell::Bash, "_wissetty_action_");
        let expected = dispatch_fixture(Shell::Zsh, "_forge_action_");

        assert_eq!(actual, expected);
        // Aliases of agents, then actions
        assert_eq!(expected.len(), 2);
        assert!(expected.iter().all(|branches| branches.len() > 2));
    }

    #[test]
    fn test_help_matches_the_dispatcher() {
        let commands = ForgeCommandManager::for_shell().list();
        // All names of each agent and each action. `*` stands for custom
        // commands and agents of the user.
        let fixture = dispatch_fixture(Shell::Zsh, "_forge_action_");
        let (agents, actions) = (&fixture[0], &fixture[1]);
        let agents = agents
            .iter()
            .map(|(alias, agent)| format!("{}|{alias}", agent.trim_matches('"')));
        let actions = actions
            .iter()
            .map(|(names, _)| names.clone())
            .filter(|names| names != "*");

        // The listed command of each group, or the group if none fits
        let mut actual = agents
            .chain(actions)
            .map(|group| {
                let names = group.split('|').collect::<Vec<_>>();
                commands
                    .iter()
                    .find(|command| {
                        std::iter::once(&command.name)
                            .chain(&command.aliases)
                            .all(|name| names.contains(&name.as_str()))
                    })
                    .map_or(group.clone(), |command| command.name.clone())
            })
            .collect::<Vec<_>>();
        actual.sort();

        let mut expected = commands
            .iter()
            .map(|command| command.name.clone())
            .collect::<Vec<_>>();
        expected.sort();
        assert_eq!(actual, expected);
    }

    /// Lists the same branches of the dispatcher of PowerShell, in the notation
    /// of ZSH.
    #[cfg(feature = "powershell")]
    fn powershell_dispatch_fixture() -> Vec<Vec<(String, String)>> {
        dispatcher_fixture(Shell::PowerShell)
            .split("switch -CaseSensitive")
            .skip(1)
            .map(|block| {
                block
                    .lines()
                    .skip(1)
                    .take_while(|line| *line != "    }")
                    .map(|line| {
                        let (names, body) = line.trim().split_once(" { ").unwrap();
                        let names = names.trim_matches(['\'', '^', '$', '(', ')']);
                        let target = body
                            .trim_end_matches(" }")
                            .trim_start_matches("$action = ")
                            .trim_start_matches("_wissetty_action_")
                            .replace("$text", "\"$input_text\"")
                            .replace("$action", "\"$user_action\"")
                            .replace("$promptOptions", "\"${prompt_options[@]}\"")
                            .replace('\'', "\"");
                        (names.replace("default", "*"), target)
                    })
                    .collect()
            })
            .collect()
    }

    #[cfg(feature = "powershell")]
    #[test]
    fn test_powershell_dispatcher_knows_the_same_commands() {
        let actual = powershell_dispatch_fixture();
        let expected = dispatch_fixture(Shell::Zsh, "_forge_action_");

        assert_eq!(actual, expected);
    }
}
