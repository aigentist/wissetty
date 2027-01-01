use std::collections::HashSet;

use forge_domain::{
    ContextSummary, ConversationId, Role, SummaryMessage, SummaryTool, SummaryToolCall, TodoChange,
    TodoChangeKind, TodoStatus,
};

/// Number of recent texts of the agent that are removed last
const RECENT_TEXTS: usize = 3;

/// Groups of entries in the order in which they are removed
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Reads, searches, fetches and file changes replaced by a later change
    Lookup,
    /// Successful commands and other tools
    Operation,
    /// Texts of the agent before the recent ones
    OlderText,
    /// Failed calls and calls without a result
    Failure,
    /// Messages of the user and answers to questions of the agent
    UserMessage,
    /// The last change of each file, the last mention of each session of a
    /// subagent, the task list and the recent texts of the agent
    Essential,
}

/// Removes entries from a summary until it fits, the least important first and
/// the oldest first within the same importance. A summary that fits is not
/// changed.
///
/// # Arguments
///
/// * `summary` - The summary to limit
/// * `fits` - Tells whether a summary is small enough
///
/// # Errors
///
/// Returns the error of `fits`
pub(crate) fn limit_summary(
    mut summary: ContextSummary,
    fits: impl Fn(&ContextSummary) -> anyhow::Result<bool>,
) -> anyhow::Result<ContextSummary> {
    if fits(&summary)? {
        return Ok(summary);
    }

    merge_task_changes(&mut summary);
    let order = removal_order(&summary);

    // Find the smallest number of entries whose removal is enough
    let (mut low, mut high) = (0, order.len());
    while low < high {
        let middle = low.midpoint(high);
        if fits(&without(&summary, order.iter().take(middle)))? {
            high = middle;
        } else {
            low = middle.saturating_add(1);
        }
    }

    Ok(without(&summary, order.iter().take(low)))
}

/// Replaces all changes of the task list with one entry for its current state,
/// at the place of the last change. Failed calls changed nothing and stay as
/// they are
fn merge_task_changes(summary: &mut ContextSummary) {
    let mut changes: Vec<_> = summary
        .todos()
        .into_iter()
        .map(|todo| {
            // Only the entry of an updated task shows its status
            let kind = if todo.status == TodoStatus::Pending {
                TodoChangeKind::Added
            } else {
                TodoChangeKind::Updated
            };
            TodoChange { todo, kind }
        })
        .collect();

    for block in summary.messages.iter_mut().rev() {
        let mut contents: Vec<_> = std::mem::take(&mut block.contents)
            .into_iter()
            .rev()
            .filter_map(|mut content| {
                if let SummaryMessage::ToolCall(SummaryToolCall {
                    tool: SummaryTool::TodoWrite { changes: old },
                    is_success,
                    ..
                }) = &mut content
                    && *is_success != Some(false)
                {
                    *old = std::mem::take(&mut changes);
                    if old.is_empty() {
                        return None;
                    }
                }
                Some(content)
            })
            .collect();
        contents.reverse();
        block.contents = contents;
    }
}

/// Returns the positions of all entries, as block and content, in the order in
/// which they are removed
fn removal_order(summary: &ContextSummary) -> Vec<(usize, usize)> {
    let mut changed_files = HashSet::new();
    let mut sessions: HashSet<ConversationId> = HashSet::new();
    let mut texts = 0_usize;
    let mut entries = vec![];

    // From the newest entry on, to recognise the last change of each file and
    // the recent texts
    for (block_index, block) in summary.messages.iter().enumerate().rev() {
        for (index, content) in block.contents.iter().enumerate().rev() {
            let stage = match content {
                SummaryMessage::Text(_) if block.role == Role::User => Stage::UserMessage,
                SummaryMessage::Text(_) => {
                    texts = texts.saturating_add(1);
                    if texts <= RECENT_TEXTS {
                        Stage::Essential
                    } else {
                        Stage::OlderText
                    }
                }
                SummaryMessage::ToolCall(call) => match &call.tool {
                    SummaryTool::TodoWrite { .. } if call.is_success == Some(false) => {
                        Stage::Failure
                    }
                    SummaryTool::TodoWrite { .. } => Stage::Essential,
                    _ if call.is_success != Some(true) => Stage::Failure,
                    SummaryTool::FileUpdate { path }
                    | SummaryTool::FileRemove { path }
                    | SummaryTool::Undo { path } => {
                        if changed_files.insert(path) {
                            Stage::Essential
                        } else {
                            Stage::Lookup
                        }
                    }
                    SummaryTool::Task { session_ids, .. } => {
                        let known = sessions.len();
                        sessions.extend(session_ids.iter().copied());
                        if sessions.len() > known {
                            Stage::Essential
                        } else {
                            Stage::Operation
                        }
                    }
                    SummaryTool::Followup { .. } => Stage::UserMessage,
                    SummaryTool::FileRead { .. }
                    | SummaryTool::Search { .. }
                    | SummaryTool::Fetch { .. }
                    | SummaryTool::TodoRead => Stage::Lookup,
                    SummaryTool::Shell { .. }
                    | SummaryTool::Plan { .. }
                    | SummaryTool::Skill { .. }
                    | SummaryTool::Mcp { .. } => Stage::Operation,
                },
            };
            entries.push((stage, block_index, index));
        }
    }

    entries.sort();
    entries
        .into_iter()
        .map(|(_, block, content)| (block, content))
        .collect()
}

/// Copies a summary without the entries at the given positions and without
/// blocks that become empty
fn without<'a>(
    summary: &ContextSummary,
    removed: impl Iterator<Item = &'a (usize, usize)>,
) -> ContextSummary {
    let removed: HashSet<_> = removed.collect();
    let mut summary = summary.clone();
    for (block_index, block) in summary.messages.iter_mut().enumerate() {
        let mut index = 0_usize;
        block.contents.retain(|_| {
            let keep = !removed.contains(&(block_index, index));
            index = index.saturating_add(1);
            keep
        });
    }
    summary.messages.retain(|block| !block.contents.is_empty());
    summary
}

#[cfg(test)]
mod tests {
    use forge_domain::{SummaryBlock, Todo};
    use pretty_assertions::assert_eq;

    use super::*;

    fn text(content: &str) -> SummaryMessage {
        SummaryMessage::content(content)
    }

    fn failed(call: SummaryToolCall) -> SummaryMessage {
        call.is_success(Some(false)).into()
    }

    fn tasks(changes: Vec<(&str, TodoStatus, TodoChangeKind)>) -> SummaryMessage {
        let changes = changes
            .into_iter()
            .map(|(content, status, kind)| TodoChange {
                todo: Todo::new(content).id("").status(status),
                kind,
            })
            .collect();
        SummaryToolCall::read("")
            .tool(SummaryTool::TodoWrite { changes })
            .into()
    }

    fn user(contents: Vec<SummaryMessage>) -> SummaryBlock {
        SummaryBlock::new(Role::User, contents)
    }

    fn assistant(contents: Vec<SummaryMessage>) -> SummaryBlock {
        SummaryBlock::new(Role::Assistant, contents)
    }

    /// One summary with entries of every stage
    fn fixture() -> ContextSummary {
        ContextSummary::new(vec![
            assistant(vec![
                text("Text 1"),
                SummaryToolCall::update("a.rs").into(),
                SummaryToolCall::shell("ls").into(),
                failed(SummaryToolCall::shell("make")),
                tasks(vec![
                    ("One", TodoStatus::Pending, TodoChangeKind::Added),
                    ("Two", TodoStatus::Pending, TodoChangeKind::Added),
                    ("Three", TodoStatus::Pending, TodoChangeKind::Added),
                ]),
            ]),
            user(vec![text("Correction")]),
            assistant(vec![
                text("Text 2"),
                SummaryToolCall::read("b.rs").into(),
                SummaryToolCall::remove("a.rs").into(),
                tasks(vec![
                    ("One", TodoStatus::Completed, TodoChangeKind::Updated),
                    ("Three", TodoStatus::Pending, TodoChangeKind::Removed),
                ]),
                text("Text 3"),
                text("Text 4"),
            ]),
        ])
    }

    /// Limits the fixture to a number of entries
    fn limited(entries: usize) -> ContextSummary {
        limit_summary(fixture(), |summary| {
            let count: usize = summary.messages.iter().map(|b| b.contents.len()).sum();
            Ok(count <= entries)
        })
        .unwrap()
    }

    fn current_tasks() -> SummaryMessage {
        tasks(vec![
            ("One", TodoStatus::Completed, TodoChangeKind::Updated),
            ("Two", TodoStatus::Pending, TodoChangeKind::Added),
        ])
    }

    fn essential_block() -> SummaryBlock {
        assistant(vec![
            text("Text 2"),
            SummaryToolCall::remove("a.rs").into(),
            current_tasks(),
            text("Text 3"),
            text("Text 4"),
        ])
    }

    #[test]
    fn test_fitting_summary_stays() {
        let actual = limited(12);

        let expected = fixture();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_replaced_changes_and_reads_go_first() {
        let actual = limited(9);

        let expected = ContextSummary::new(vec![
            assistant(vec![
                text("Text 1"),
                SummaryToolCall::shell("ls").into(),
                failed(SummaryToolCall::shell("make")),
            ]),
            user(vec![text("Correction")]),
            essential_block(),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_oldest_entry_of_a_stage_goes_first() {
        let actual = limited(10);

        let expected = ContextSummary::new(vec![
            assistant(vec![
                text("Text 1"),
                SummaryToolCall::shell("ls").into(),
                failed(SummaryToolCall::shell("make")),
            ]),
            user(vec![text("Correction")]),
            assistant(vec![
                text("Text 2"),
                SummaryToolCall::read("b.rs").into(),
                SummaryToolCall::remove("a.rs").into(),
                current_tasks(),
                text("Text 3"),
                text("Text 4"),
            ]),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_commands_go_before_older_texts() {
        let actual = limited(8);

        let expected = ContextSummary::new(vec![
            assistant(vec![text("Text 1"), failed(SummaryToolCall::shell("make"))]),
            user(vec![text("Correction")]),
            essential_block(),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_older_texts_go_before_failures() {
        let actual = limited(7);

        let expected = ContextSummary::new(vec![
            assistant(vec![failed(SummaryToolCall::shell("make"))]),
            user(vec![text("Correction")]),
            essential_block(),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failures_go_before_messages_of_the_user() {
        let actual = limited(6);

        let expected = ContextSummary::new(vec![user(vec![text("Correction")]), essential_block()]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_messages_of_the_user_go_before_the_essential_entries() {
        let actual = limited(5);

        let expected = ContextSummary::new(vec![essential_block()]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_answers_stay_as_long_as_messages_of_the_user() {
        let setup = ContextSummary::new(vec![assistant(vec![
            SummaryToolCall::followup("Which database?").into(),
            failed(SummaryToolCall::shell("make")),
        ])]);

        let actual = limit_summary(setup, |summary| {
            Ok(summary
                .messages
                .iter()
                .all(|block| block.contents.len() <= 1))
        })
        .unwrap();

        let expected = ContextSummary::new(vec![assistant(vec![
            SummaryToolCall::followup("Which database?").into(),
        ])]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_last_mention_of_each_session_stays() {
        let ids = [ConversationId::generate(), ConversationId::generate()];
        let task = |session_ids: Vec<ConversationId>| -> SummaryMessage {
            SummaryToolCall::read("")
                .tool(SummaryTool::Task { agent_id: "sage".to_string(), session_ids })
                .into()
        };
        let setup = ContextSummary::new(vec![
            assistant(vec![
                task(vec![ids[0]]),
                task(vec![ids[0], ids[1]]),
                task(vec![]),
            ]),
            user(vec![text("Correction")]),
            assistant(vec![task(vec![ids[0]])]),
        ]);

        let actual = limit_summary(setup, |summary| {
            let count: usize = summary.messages.iter().map(|b| b.contents.len()).sum();
            Ok(count <= 2)
        })
        .unwrap();

        let expected = ContextSummary::new(vec![
            assistant(vec![task(vec![ids[0], ids[1]])]),
            assistant(vec![task(vec![ids[0]])]),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_limit_also_applies_to_the_essential_entries() {
        let actual = limited(1);

        let expected = ContextSummary::new(vec![assistant(vec![text("Text 4")])]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_failed_task_change_is_a_failure() {
        let valid = || tasks(vec![("One", TodoStatus::Pending, TodoChangeKind::Added)]);
        let rejected = || {
            let mut message = tasks(vec![("Two", TodoStatus::Pending, TodoChangeKind::Added)]);
            if let SummaryMessage::ToolCall(call) = &mut message {
                call.is_success = Some(false);
            }
            message
        };
        let fixture = ContextSummary::new(vec![assistant(vec![
            SummaryToolCall::shell("ls").into(),
            valid(),
            rejected(),
        ])]);
        let limit = |entries: usize| {
            limit_summary(fixture.clone(), |summary| {
                Ok(summary
                    .messages
                    .iter()
                    .map(|b| b.contents.len())
                    .sum::<usize>()
                    <= entries)
            })
            .unwrap()
        };

        let actual = (limit(2), limit(1));

        let expected = (
            ContextSummary::new(vec![assistant(vec![valid(), rejected()])]),
            ContextSummary::new(vec![assistant(vec![valid()])]),
        );
        assert_eq!(actual, expected);
    }
}
