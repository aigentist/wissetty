use std::path::{Path, PathBuf};

use forge_domain::{
    CallHeader, CallKind, ChatResponseContent, Environment, TitleFormat, ToolCatalog, absolute_path,
};

use crate::fmt::content::FormatContent;
use crate::utils::{format_display_path, single_line};

impl FormatContent for ToolCatalog {
    fn to_content(&self, env: &Environment) -> Option<ChatResponseContent> {
        let display_path_for = |path: &str| format_display_path(Path::new(path), env.cwd.as_path());
        let file_path_for = |path: &str| absolute_path(Path::new(path), env.cwd.as_path());

        match self {
            ToolCatalog::Read(input) => {
                let display_path = display_path_for(&input.file_path);
                let is_explicit_range = input.range.is_some();
                let mut subtitle = display_path;
                if is_explicit_range && let Some(range) = &input.range {
                    match (range.start_line, range.end_line) {
                        (Some(start), Some(end)) => {
                            subtitle.push_str(&format!(":{start}-{end}"));
                        }
                        (Some(start), None) => {
                            subtitle.push_str(&format!(":{start}"));
                        }
                        (None, Some(end)) => {
                            subtitle.push_str(&format!(":1-{end}"));
                        }
                        (None, None) => {}
                    }
                };
                Some(
                    TitleFormat::debug("Read")
                        .sub_title(subtitle)
                        .path(file_path_for(&input.file_path))
                        .kind(CallKind::Read)
                        .into(),
                )
            }
            ToolCatalog::Write(input) => {
                let path = PathBuf::from(&input.file_path);
                let display_path = display_path_for(&input.file_path);
                let title = match (path.exists(), input.overwrite) {
                    (true, true) => "Overwrite",
                    (true, false) => {
                        // Case: file exists but overwrite is false then we
                        // throw error from tool,
                        // so it's good idea to not print anything on CLI.
                        return None;
                    }
                    (false, _) => "Create",
                };
                Some(
                    TitleFormat::debug(title)
                        .sub_title(display_path)
                        .path(file_path_for(&input.file_path))
                        .kind(CallKind::Change)
                        .into(),
                )
            }
            ToolCatalog::FsSearch(input) => {
                let formatted_dir = input.path.as_deref().unwrap_or(".");
                let formatted_dir = display_path_for(formatted_dir);

                let title = match (&input.glob, &input.file_type) {
                    (Some(glob), _) => {
                        format!(
                            "Search for '{}' in '{}' files at {}",
                            input.pattern, glob, formatted_dir
                        )
                    }
                    (None, Some(file_type)) => {
                        format!(
                            "Search for '{}' in {} files at {}",
                            input.pattern, file_type, formatted_dir
                        )
                    }
                    (None, None) => {
                        format!("Search for '{}' at {}", input.pattern, formatted_dir)
                    }
                };
                let files = input.glob.as_ref().or(input.file_type.as_ref());
                let files = files.map(|files| format!(" {files}")).unwrap_or_default();
                let header = CallHeader::new(CallKind::Read, "Search")
                    .parameters(format!("'{}'{files} in {formatted_dir}", input.pattern));
                Some(TitleFormat::debug(title).header(header).into())
            }
            ToolCatalog::Remove(input) => {
                let display_path = display_path_for(&input.path);
                Some(
                    TitleFormat::debug("Remove")
                        .sub_title(display_path)
                        .path(file_path_for(&input.path))
                        .kind(CallKind::Remove)
                        .into(),
                )
            }
            ToolCatalog::Patch(input) => {
                let display_path = display_path_for(&input.file_path);
                let operation_name = if input.replace_all {
                    "Replace All"
                } else {
                    "Replace"
                };
                Some(
                    TitleFormat::debug(operation_name)
                        .sub_title(display_path)
                        .path(file_path_for(&input.file_path))
                        .kind(CallKind::Change)
                        .into(),
                )
            }
            ToolCatalog::MultiPatch(input) => {
                let display_path = display_path_for(&input.file_path);
                Some(
                    TitleFormat::debug("Replace")
                        .sub_title(format!("{} ({} edits)", display_path, input.edits.len()))
                        .path(file_path_for(&input.file_path))
                        .kind(CallKind::Change)
                        .into(),
                )
            }
            ToolCatalog::Undo(input) => {
                let display_path = display_path_for(&input.path);
                Some(
                    TitleFormat::debug("Undo")
                        .sub_title(display_path)
                        .path(file_path_for(&input.path))
                        .kind(CallKind::Change)
                        .into(),
                )
            }
            ToolCatalog::Shell(input) => Some(
                TitleFormat::debug(format!("Execute [{}]", env.shell))
                    .sub_title(&input.command)
                    .header(CallHeader::new(CallKind::Run, "Execute").parameters(&input.command))
                    .into(),
            ),
            ToolCatalog::Fetch(input) => Some(
                TitleFormat::debug("GET")
                    .sub_title(&input.url)
                    .kind(CallKind::Read)
                    .into(),
            ),
            ToolCatalog::Followup(input) => Some(
                TitleFormat::debug("Follow-up")
                    .sub_title(&input.question)
                    .kind(CallKind::Read)
                    .into(),
            ),
            ToolCatalog::AskUser(input) => Some(
                TitleFormat::debug("Question")
                    .sub_title(single_line(&input.question))
                    .kind(CallKind::Read)
                    .into(),
            ),
            ToolCatalog::Worktree(input) => Some(
                TitleFormat::debug("Worktree")
                    .sub_title(single_line(&input.command()))
                    .kind(CallKind::Change)
                    .into(),
            ),
            ToolCatalog::Plan(_) => None,
            ToolCatalog::Skill(input) => Some(
                TitleFormat::debug("Skill")
                    .sub_title(input.name.to_lowercase())
                    .kind(CallKind::Read)
                    .into(),
            ),
            ToolCatalog::TodoWrite(input) => Some(
                TitleFormat::debug("Update Todos")
                    .sub_title(format!("{} item(s)", input.todos.len()))
                    .kind(CallKind::Read)
                    .into(),
            ),
            ToolCatalog::TodoRead(_) => {
                Some(TitleFormat::debug("Read Todos").kind(CallKind::Read).into())
            }
            ToolCatalog::Task(input) => Some(
                TitleFormat::debug("Task")
                    .sub_title(&input.agent_id)
                    .kind(CallKind::Agent)
                    .into(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use fake::{Fake, Faker};
    use forge_domain::{
        AskUser, FSMultiPatch, FSPatch, FSRead, FSRemove, FSSearch, FSUndo, FSWrite, Shell,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_ask_user_prints_the_question_on_one_line_and_escapes_it() {
        let env: Environment = Faker.fake();
        let fixture = ToolCatalog::AskUser(AskUser::default().question("Which\none? \u{1b}[2J"));

        let actual = match fixture.to_content(&env) {
            Some(ChatResponseContent::ToolInput(title)) => (title.title, title.sub_title),
            other => panic!("Expected a title, got {other:?}"),
        };

        let expected = (
            "Question".to_string(),
            Some("Which one? \\u{1b}[2J".to_string()),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_header_names_the_tool_and_its_parameters() {
        let env = Environment { cwd: PathBuf::from("/project"), ..Faker.fake() };
        let fixture = [
            ToolCatalog::Shell(Shell { command: "cargo test".to_string(), ..Default::default() }),
            ToolCatalog::FsSearch(FSSearch {
                pattern: "fn main".to_string(),
                glob: Some("*.rs".to_string()),
                path: Some("/project/src".to_string()),
                ..Default::default()
            }),
            ToolCatalog::Remove(FSRemove { path: "/project/old.rs".to_string() }),
        ];

        let actual = fixture.map(|tool| match tool.to_content(&env) {
            Some(ChatResponseContent::ToolInput(title)) => title.header,
            other => panic!("Expected a title, got {other:?}"),
        });

        let expected = [
            CallHeader::new(CallKind::Run, "Execute").parameters("cargo test"),
            CallHeader::new(CallKind::Read, "Search").parameters("'fn main' *.rs in src"),
            CallHeader::new(CallKind::Remove, "Remove").parameters("old.rs"),
        ]
        .map(Some);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_path_is_the_absolute_path_of_the_file() {
        let env = Environment { cwd: PathBuf::from("/project"), ..Faker.fake() };
        let fixture = ["/project/src/a.rs", "src/a.rs", "docs/../src/a.rs"]
            .map(|path| ToolCatalog::Remove(FSRemove { path: path.to_string() }));

        let actual = fixture.map(|tool| match tool.to_content(&env) {
            Some(ChatResponseContent::ToolInput(title)) => title.path,
            other => panic!("Expected a title, got {other:?}"),
        });

        let expected = [(); 3].map(|_| Some(PathBuf::from("/project/src/a.rs")));
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_calls_that_name_a_file_have_its_path() {
        let env = Environment { cwd: PathBuf::from("/project"), ..Faker.fake() };
        let file = "/project/a.rs".to_string();
        let fixture = [
            ToolCatalog::Read(FSRead { file_path: file.clone(), ..Default::default() }),
            ToolCatalog::Write(FSWrite { file_path: file.clone(), ..Default::default() }),
            ToolCatalog::Patch(FSPatch { file_path: file.clone(), ..Default::default() }),
            ToolCatalog::MultiPatch(FSMultiPatch { file_path: file.clone(), ..Default::default() }),
            ToolCatalog::Undo(FSUndo { path: file }),
        ];

        let actual = fixture.map(|tool| match tool.to_content(&env) {
            Some(ChatResponseContent::ToolInput(title)) => title.path,
            other => panic!("Expected a title, got {other:?}"),
        });

        let expected = [(); 5].map(|_| Some(PathBuf::from("/project/a.rs")));
        assert_eq!(actual, expected);
    }
}
