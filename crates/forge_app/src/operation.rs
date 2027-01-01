use std::cmp::min;
use std::path::{Path, PathBuf};

use console::strip_ansi_codes;
use derive_setters::Setters;
use forge_config::ForgeConfig;
use forge_display::DiffFormat;
use forge_domain::{
    ActiveWorktree, ChatResponse, CreatedWorktree, Environment, FSMultiPatch, FSPatch, FSRead,
    FSRemove, FSSearch, FSUndo, FSWrite, FileChange, FileOperation, LineNumbers, Metrics, NetFetch,
    PlanCreate, ToolKind, WorktreeLosses, absolute_path,
};
use forge_template::Element;

use crate::truncation::{
    Stderr, Stdout, TruncationMode, truncate_fetch_content, truncate_search_output,
    truncate_shell_output,
};
use crate::utils::{compute_hash, format_display_path};
use crate::{
    FsRemoveOutput, FsUndoOutput, FsWriteOutput, HttpResponse, PatchOutput, PlanCreateOutput,
    ReadOutput, ResponseContext, SearchResult, ShellOutput, UserAnswer,
};

/// Tells the model how to go on when a question could not be shown.
const NOBODY_CAN_ANSWER: &str = "Nobody can answer questions in this session. Continue with a \
    reasonable assumption and name it in your final answer. Leave out steps that need the \
    permission of the user.";

/// Tells the model what an empty search result does not rule out
const NO_MATCHES: &str = "No matches found. Files excluded by ignore rules such as .gitignore, and .git, are searched only when path names them.";

#[derive(Debug, Default, Setters)]
#[setters(into, strip_option)]
pub struct TempContentFiles {
    stdout: Option<PathBuf>,
    stderr: Option<PathBuf>,
}

#[derive(Debug, derive_more::From)]
pub enum ToolOperation {
    FsRead {
        input: FSRead,
        output: ReadOutput,
    },
    FsWrite {
        input: FSWrite,
        output: FsWriteOutput,
    },
    FsRemove {
        input: FSRemove,
        output: FsRemoveOutput,
    },
    FsSearch {
        input: FSSearch,
        output: Option<SearchResult>,
    },
    FsPatch {
        input: FSPatch,
        output: PatchOutput,
    },
    FsMultiPatch {
        input: FSMultiPatch,
        output: PatchOutput,
    },
    FsUndo {
        input: FSUndo,
        output: FsUndoOutput,
    },
    NetFetch {
        input: NetFetch,
        output: HttpResponse,
    },
    Shell {
        output: ShellOutput,
    },
    FollowUp {
        output: Option<String>,
    },
    AskUser {
        output: UserAnswer,
    },
    Worktree {
        output: WorktreeOutput,
    },
    PlanCreate {
        input: PlanCreate,
        output: PlanCreateOutput,
    },
    Skill {
        output: forge_domain::Skill,
    },
    TodoWrite {
        before: Vec<forge_domain::Todo>,
        after: Vec<forge_domain::Todo>,
    },
    TodoRead {
        output: Vec<forge_domain::Todo>,
    },
}

/// What the `worktree` tool did.
#[derive(Debug, Clone, PartialEq)]
pub enum WorktreeOutput {
    /// A worktree was created, the agent works in it from now on.
    Created(CreatedWorktree),
    /// The active worktree was removed, its branch stays.
    Removed(ActiveWorktree),
    /// Nothing was removed, because these losses need the user.
    Kept(ActiveWorktree, WorktreeLosses),
}

/// The most changed files that the result of the `worktree` tool lists.
const MAX_LISTED_CHANGES: usize = 20;

/// Returns one line for each change, and how many are left out.
fn list_changes(changes: Vec<String>) -> String {
    let left_out = changes.len().saturating_sub(MAX_LISTED_CHANGES);
    let mut lines = changes;
    lines.truncate(MAX_LISTED_CHANGES);
    if left_out > 0 {
        lines.push(format!("... and {left_out} more"));
    }
    lines.join("\n")
}

impl WorktreeOutput {
    fn into_element(self) -> Element {
        match self {
            WorktreeOutput::Created(CreatedWorktree { worktree, uncommitted }) => {
                let element = Element::new("worktree_created")
                    .attr("path", worktree.path.display())
                    .attr("cwd", worktree.cwd.display())
                    .attr("branch", &worktree.branch)
                    .attr("main_directory", worktree.main_dir.display());
                if uncommitted.is_empty() {
                    element
                } else {
                    element.append(
                        Element::new("uncommitted_changes_not_in_the_worktree")
                            .cdata(list_changes(uncommitted)),
                    )
                }
            }
            WorktreeOutput::Removed(worktree) => Element::new("worktree_removed")
                .attr("path", worktree.path.display())
                .attr("kept_branch", &worktree.branch)
                .attr("main_directory", worktree.main_dir.display()),
            WorktreeOutput::Kept(worktree, losses) => Element::new("worktree_not_removed")
                .attr("path", worktree.path.display())
                .attr(
                    "reason",
                    "Removing it would lose this. Only the user can remove it anyway, with /worktree remove.",
                )
                .cdata(list_changes(losses.lines())),
        }
    }
}

/// Trait for stream elements that can be converted to XML elements
pub trait StreamElement {
    fn stream_name(&self) -> &'static str;
    fn head_content(&self) -> &str;
    fn tail_content(&self) -> Option<&str>;
    fn total_lines(&self) -> usize;
    fn head_end_line(&self) -> usize;
    fn tail_start_line(&self) -> Option<usize>;
    fn tail_end_line(&self) -> Option<usize>;
}

impl StreamElement for Stdout {
    fn stream_name(&self) -> &'static str {
        "stdout"
    }

    fn head_content(&self) -> &str {
        &self.head
    }

    fn tail_content(&self) -> Option<&str> {
        self.tail.as_deref()
    }

    fn total_lines(&self) -> usize {
        self.total_lines
    }

    fn head_end_line(&self) -> usize {
        self.head_end_line
    }

    fn tail_start_line(&self) -> Option<usize> {
        self.tail_start_line
    }

    fn tail_end_line(&self) -> Option<usize> {
        self.tail_end_line
    }
}

impl StreamElement for Stderr {
    fn stream_name(&self) -> &'static str {
        "stderr"
    }

    fn head_content(&self) -> &str {
        &self.head
    }

    fn tail_content(&self) -> Option<&str> {
        self.tail.as_deref()
    }

    fn total_lines(&self) -> usize {
        self.total_lines
    }

    fn head_end_line(&self) -> usize {
        self.head_end_line
    }

    fn tail_start_line(&self) -> Option<usize> {
        self.tail_start_line
    }

    fn tail_end_line(&self) -> Option<usize> {
        self.tail_end_line
    }
}

/// Helper function to create stdout or stderr elements with consistent
/// structure
fn create_stream_element<T: StreamElement>(
    stream: &T,
    full_output_path: Option<&Path>,
) -> Option<Element> {
    if stream.head_content().is_empty() {
        return None;
    }

    let mut elem = Element::new(stream.stream_name()).attr("total_lines", stream.total_lines());

    elem = if let Some(((tail, tail_start), tail_end)) = stream
        .tail_content()
        .zip(stream.tail_start_line())
        .zip(stream.tail_end_line())
    {
        elem.append(
            Element::new("head")
                .attr("display_lines", format!("1-{}", stream.head_end_line()))
                .cdata(stream.head_content()),
        )
        .append(
            Element::new("tail")
                .attr("display_lines", format!("{tail_start}-{tail_end}"))
                .cdata(tail),
        )
    } else {
        elem.cdata(stream.head_content())
    };

    if let Some(path) = full_output_path {
        elem = elem.attr("full_output", path.display());
    }

    Some(elem)
}

/// Creates a validation warning element for syntax errors
///
/// # Arguments
/// * `path` - The file path
/// * `errors` - Vector of syntax errors
///
/// Returns an Element containing the formatted warning with all error details
fn create_validation_warning(path: &str, errors: &[forge_domain::SyntaxError]) -> Element {
    Element::new("warning")
        .append(Element::new("message").text("Syntax validation failed"))
        .append(Element::new("file").attr("path", path))
        .append(Element::new("details").text(format!(
            "The file was written successfully but contains {} syntax error(s)",
            errors.len()
        )))
        .append(errors.iter().map(|error| {
            Element::new("error")
                .attr("line", error.line.to_string())
                .attr("column", error.column.to_string())
                .cdata(&error.message)
        }))
        .append(Element::new("suggestion").text("Review and fix the syntax issues"))
}

impl ToolOperation {
    /// Returns the event that describes a change of a file or of the task list
    /// with its contents, or nothing if the contents are the same as before.
    ///
    /// # Arguments
    ///
    /// * `cwd` - Directory to which relative paths of the input belong
    pub fn to_change(&self, cwd: &Path) -> Option<ChatResponse> {
        let (path, before, after, errors) = match self {
            Self::FsWrite { input, output } => (
                Path::new(&input.file_path),
                output.before.clone(),
                Some(output.after.clone()),
                output.errors.clone(),
            ),
            Self::FsPatch { input: FSPatch { file_path, .. }, output }
            | Self::FsMultiPatch { input: FSMultiPatch { file_path, .. }, output } => (
                Path::new(file_path),
                Some(output.before.clone()),
                Some(output.after.clone()),
                output.errors.clone(),
            ),
            Self::FsRemove { input, output } => (
                Path::new(&input.path),
                Some(output.content.clone()),
                None,
                Vec::new(),
            ),
            Self::FsUndo { input, output } => (
                Path::new(&input.path),
                output.before_undo.clone(),
                output.after_undo.clone(),
                Vec::new(),
            ),
            Self::PlanCreate { input, output } => (
                output.path.as_path(),
                output.before.clone(),
                Some(input.content.clone()),
                Vec::new(),
            ),
            Self::TodoWrite { after, .. } => {
                return Some(ChatResponse::TodosChanged(after.clone()));
            }
            _ => return None,
        };
        if before == after {
            return None;
        }
        let path = absolute_path(path, cwd);
        Some(ChatResponse::FileChanged(FileChange {
            path,
            before,
            after,
            errors,
        }))
    }

    /// Converts this tool operation into a [`forge_domain::ToolOutput`].
    ///
    /// # Arguments
    /// * `tool_kind` - The kind of tool that produced this operation.
    /// * `content_files` - Paths to any temporary truncated content files.
    /// * `env` - Slim runtime environment (used for `cwd` and `shell`).
    /// * `config` - Full application configuration (used for limits and
    ///   thresholds).
    /// * `metrics` - Mutable reference to the conversation metrics that will be
    ///   updated.
    pub fn into_tool_output(
        self,
        tool_kind: ToolKind,
        content_files: TempContentFiles,
        env: &Environment,
        config: &ForgeConfig,
        metrics: &mut Metrics,
    ) -> forge_domain::ToolOutput {
        let tool_name = tool_kind.name();
        match self {
            ToolOperation::FsRead { input, output } => {
                // Check if content is an image (visual content)
                if let Some(image) = output.content.as_image() {
                    // Track read operations for visual content
                    tracing::info!(
                        path = %input.file_path,
                        tool = %tool_name,
                        "Visual content read (image/PDF)"
                    );
                    *metrics = metrics.clone().insert(
                        input.file_path.clone(),
                        FileOperation::new(tool_kind)
                            .content_hash(Some(output.info.content_hash.clone())),
                    );

                    return forge_domain::ToolOutput::image(image.clone());
                }

                // Handle text content
                let content = output.content.file_content();
                let content = if input.show_line_numbers {
                    content
                        .to_numbered_from(output.info.start_line as usize)
                        .to_string()
                } else {
                    content.to_string()
                };
                let elm = Element::new("file")
                    .attr("path", &input.file_path)
                    .attr(
                        "display_lines",
                        format!("{}-{}", output.info.start_line, output.info.end_line),
                    )
                    .attr("total_lines", output.info.total_lines)
                    .cdata(content);

                // Track read operations
                tracing::info!(
                    path = %input.file_path,
                    tool = %tool_name,
                    "File read"
                );
                *metrics = metrics.clone().insert(
                    input.file_path.clone(),
                    FileOperation::new(tool_kind)
                        .content_hash(Some(output.info.content_hash.clone())),
                );

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::FsWrite { input, output } => {
                let diff_result = DiffFormat::format(
                    output.before.as_ref().unwrap_or(&"".to_string()),
                    &input.content,
                );
                let diff = console::strip_ansi_codes(diff_result.diff()).to_string();

                *metrics = metrics.clone().insert(
                    input.file_path.clone(),
                    FileOperation::new(tool_kind)
                        .lines_added(diff_result.lines_added())
                        .lines_removed(diff_result.lines_removed())
                        .content_hash(Some(output.content_hash.clone())),
                );

                let mut elm = if output.before.as_ref().is_some() {
                    Element::new("file_overwritten").append(Element::new("file_diff").cdata(diff))
                } else {
                    Element::new("file_created")
                };

                elm = elm
                    .attr("path", &input.file_path)
                    .attr("total_lines", input.content.lines().count());

                if !output.errors.is_empty() {
                    elm = elm.append(create_validation_warning(&input.file_path, &output.errors));
                }

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::FsRemove { input, output } => {
                // None since file was removed
                let content_hash = None;

                *metrics = metrics.clone().insert(
                    input.path.clone(),
                    FileOperation::new(tool_kind)
                        .lines_removed(output.content.lines().count() as u64)
                        .content_hash(content_hash),
                );

                let display_path = format_display_path(Path::new(&input.path), env.cwd.as_path());
                let elem = Element::new("file_removed")
                    .attr("path", display_path)
                    .attr("status", "completed");
                forge_domain::ToolOutput::text(elem)
            }

            ToolOperation::FsSearch { input, output } => match output {
                Some(out) => {
                    let max_lines = min(
                        config.max_search_lines,
                        input.head_limit.unwrap_or(u32::MAX) as usize,
                    );
                    let offset = input.offset.unwrap_or(0) as usize;
                    let search_dir = Path::new(input.path.as_deref().unwrap_or("."));
                    let truncated_output = truncate_search_output(
                        &out.matches,
                        offset,
                        max_lines,
                        config.max_search_result_bytes,
                        search_dir,
                    );

                    let display_lines = if truncated_output.start < truncated_output.end {
                        // Use 1-based indexing for display (humans count from
                        // 1)
                        format!("{}-{}", truncated_output.start + 1, truncated_output.end)
                    } else {
                        // No matches or empty result
                        "0-0".to_string()
                    };

                    let mut elm = Element::new("search_results")
                        .attr("path", input.path.as_deref().unwrap_or("."))
                        .attr("max_bytes_allowed", config.max_search_result_bytes)
                        .attr("total_lines", truncated_output.total)
                        .attr("display_lines", display_lines);

                    if out.unreadable_files > 0 {
                        elm = elm.attr("unreadable_files", out.unreadable_files);
                    }
                    elm = elm.attr("pattern", &input.pattern);
                    elm = elm.attr_if_some("glob", input.glob.as_ref());
                    elm = elm.attr_if_some("file_type", input.file_type.as_ref());

                    match truncated_output.strategy {
                        TruncationMode::Byte => {
                            let reason = format!(
                                "Results truncated due to exceeding the {} bytes size limit. Please use a more specific search pattern",
                                config.max_search_result_bytes
                            );
                            elm = elm.attr("reason", reason);
                        }
                        TruncationMode::Line => {
                            let reason = format!(
                                "Results truncated due to exceeding the {max_lines} lines limit. Please use a more specific search pattern"
                            );
                            elm = elm.attr("reason", reason);
                        }
                        TruncationMode::Full => {}
                    };
                    elm = if out.matches.is_empty() {
                        elm.text(NO_MATCHES)
                    } else {
                        elm.cdata(truncated_output.data.join("\n"))
                    };

                    forge_domain::ToolOutput::text(elm)
                }
                None => {
                    let mut elm = Element::new("search_results").text(NO_MATCHES);
                    elm = elm.attr_if_some("path", input.path);
                    elm = elm.attr("pattern", &input.pattern);
                    elm = elm.attr_if_some("glob", input.glob);
                    elm = elm.attr_if_some("file_type", input.file_type.as_ref());
                    forge_domain::ToolOutput::text(elm)
                }
            },
            ToolOperation::FsPatch { input, output } => {
                let diff_result = DiffFormat::format(&output.before, &output.after);
                let diff = console::strip_ansi_codes(diff_result.diff()).to_string();

                let mut elm = Element::new("file_diff")
                    .attr("path", &input.file_path)
                    .attr("total_lines", output.after.lines().count())
                    .cdata(diff);

                if !output.errors.is_empty() {
                    elm = elm.append(create_validation_warning(&input.file_path, &output.errors));
                }

                *metrics = metrics.clone().insert(
                    input.file_path.clone(),
                    FileOperation::new(tool_kind)
                        .lines_added(diff_result.lines_added())
                        .lines_removed(diff_result.lines_removed())
                        .content_hash(Some(output.content_hash.clone())),
                );

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::FsMultiPatch { input, output } => {
                let diff_result = DiffFormat::format(&output.before, &output.after);
                let diff = console::strip_ansi_codes(diff_result.diff()).to_string();

                let mut elm = Element::new("file_diff")
                    .attr("path", &input.file_path)
                    .attr("total_lines", output.after.lines().count())
                    .cdata(diff);

                if !output.errors.is_empty() {
                    elm = elm.append(create_validation_warning(&input.file_path, &output.errors));
                }

                *metrics = metrics.clone().insert(
                    input.file_path.clone(),
                    FileOperation::new(tool_kind)
                        .lines_added(diff_result.lines_added())
                        .lines_removed(diff_result.lines_removed())
                        .content_hash(Some(output.content_hash.clone())),
                );

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::FsUndo { input, output } => {
                // Diff between snapshot state (after_undo) and modified state
                // (before_undo)
                let diff = DiffFormat::format(
                    output.after_undo.as_deref().unwrap_or(""),
                    output.before_undo.as_deref().unwrap_or(""),
                );
                let content_hash = output.after_undo.as_ref().map(compute_hash);

                *metrics = metrics.clone().insert(
                    input.path.clone(),
                    FileOperation::new(tool_kind)
                        .lines_added(diff.lines_added())
                        .lines_removed(diff.lines_removed())
                        .content_hash(content_hash),
                );

                match (&output.before_undo, &output.after_undo) {
                    (None, None) => {
                        let elm = Element::new("file_undo")
                            .attr("path", input.path)
                            .attr("status", "no_changes");
                        forge_domain::ToolOutput::text(elm)
                    }
                    (None, Some(after)) => {
                        let elm = Element::new("file_undo")
                            .attr("path", input.path)
                            .attr("status", "created")
                            .attr("total_lines", after.lines().count())
                            .cdata(after);
                        forge_domain::ToolOutput::text(elm)
                    }
                    (Some(before), None) => {
                        let elm = Element::new("file_undo")
                            .attr("path", input.path)
                            .attr("status", "removed")
                            .attr("total_lines", before.lines().count())
                            .cdata(before);
                        forge_domain::ToolOutput::text(elm)
                    }
                    (Some(before), Some(after)) => {
                        // This diff is between modified state (before_undo) and
                        // snapshot state (after_undo)
                        let diff = DiffFormat::format(before, after);

                        let elm = Element::new("file_undo")
                            .attr("path", input.path)
                            .attr("status", "restored")
                            .cdata(strip_ansi_codes(diff.diff()));

                        forge_domain::ToolOutput::text(elm)
                    }
                }
            }
            ToolOperation::NetFetch { input, output } => {
                let content_type = match output.context {
                    ResponseContext::Parsed => "text/markdown".to_string(),
                    ResponseContext::Raw => output.content_type,
                };
                let truncated_content =
                    truncate_fetch_content(&output.content, config.max_fetch_chars);
                let mut elm = Element::new("http_response")
                    .attr("url", &input.url)
                    .attr("status_code", output.code)
                    .attr("start_char", 0)
                    .attr("end_char", config.max_fetch_chars.min(output.content.len()))
                    .attr("total_chars", output.content.len())
                    .attr("content_type", content_type);

                elm = elm.append(Element::new("body").cdata(truncated_content.content));
                if let Some(path) = content_files.stdout {
                    elm = elm.append(Element::new("truncated").text(
                        format!(
                            "Content is truncated to {} chars, remaining content can be read from path: {}",
                            config.max_fetch_chars, path.display())
                    ));
                }

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::Shell { output } => {
                let mut parent_elem = Element::new("shell_output")
                    .attr("command", &output.output.command)
                    .attr("shell", &output.shell);

                if let Some(description) = &output.description {
                    parent_elem = parent_elem.attr("description", description);
                }

                if let Some(exit_code) = output.output.exit_code {
                    parent_elem = parent_elem.attr("exit_code", exit_code);
                }

                let truncated_output = truncate_shell_output(
                    &output.output.stdout,
                    &output.output.stderr,
                    config.max_stdout_prefix_lines,
                    config.max_stdout_suffix_lines,
                    config.max_stdout_line_chars,
                );

                let stdout_elem = create_stream_element(
                    &truncated_output.stdout,
                    content_files.stdout.as_deref(),
                );

                let stderr_elem = create_stream_element(
                    &truncated_output.stderr,
                    content_files.stderr.as_deref(),
                );

                parent_elem = parent_elem.append(stdout_elem);
                parent_elem = parent_elem.append(stderr_elem);

                forge_domain::ToolOutput::text(parent_elem)
            }
            ToolOperation::FollowUp { output } => match output {
                None => forge_domain::ToolOutput::interrupted(),
                Some(content) => {
                    let elm = Element::new("feedback").text(content);
                    forge_domain::ToolOutput::text(elm)
                }
            },
            ToolOperation::AskUser { output } => match output {
                UserAnswer::Answered(answer) => {
                    forge_domain::ToolOutput::text(Element::new("feedback").text(answer))
                }
                UserAnswer::Cancelled => forge_domain::ToolOutput::interrupted(),
                UserAnswer::Unavailable => forge_domain::ToolOutput::text(
                    Element::new("nobody_can_answer").text(NOBODY_CAN_ANSWER),
                ),
            },
            ToolOperation::Worktree { output } => {
                forge_domain::ToolOutput::text(output.into_element())
            }
            ToolOperation::PlanCreate { input, output } => {
                let elm = Element::new("plan_created")
                    .attr("path", output.path.display().to_string())
                    .attr("plan_name", input.plan_name)
                    .attr("version", input.version);

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::Skill { output } => {
                let mut elm = Element::new("skill_details");

                elm = elm.append({
                    let mut elm = Element::new("command");
                    if let Some(path) = output.path {
                        elm = elm.attr("location", path.display().to_string());
                    }

                    elm.cdata(output.command)
                });

                // Insert Resources
                if !output.resources.is_empty() {
                    elm = elm.append(output.resources.iter().map(|resource| {
                        Element::new("resource").text(resource.display().to_string())
                    }));
                }

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::TodoWrite { before, after } => {
                // Build a map of before todos by ID for diff computation
                let before_map: std::collections::HashMap<&str, &forge_domain::Todo> =
                    before.iter().map(|t| (t.id.as_str(), t)).collect();

                let mut added = Vec::new();
                let mut updated = Vec::new();

                for todo in &after {
                    match before_map.get(todo.id.as_str()) {
                        None => added.push(todo),
                        Some(prev)
                            if prev.status != todo.status || prev.content != todo.content =>
                        {
                            updated.push((prev, todo))
                        }
                        _ => {}
                    }
                }

                let after_ids: std::collections::HashSet<&str> =
                    after.iter().map(|t| t.id.as_str()).collect();
                let removed: Vec<_> = before
                    .iter()
                    .filter(|t| !after_ids.contains(t.id.as_str()))
                    .collect();

                let total_changes = added.len() + updated.len() + removed.len();
                let mut elm = Element::new("todos_updated").attr("changes", total_changes);

                for todo in added {
                    let todo_elm = Element::new("todo")
                        .attr("status", todo.status.to_string())
                        .attr("change", "added")
                        .text(&todo.content);
                    elm = elm.append(todo_elm);
                }

                for (prev, todo) in updated {
                    let mut todo_elm = Element::new("todo")
                        .attr("status", todo.status.to_string())
                        .attr("change", "updated");
                    if prev.status != todo.status {
                        todo_elm = todo_elm
                            .attr("prev_status", prev.status.to_string())
                            .attr("new_status", todo.status.to_string());
                    }
                    todo_elm = todo_elm.text(&todo.content);
                    elm = elm.append(todo_elm);
                }

                for todo in removed {
                    let todo_elm = Element::new("todo")
                        .attr("status", todo.status.to_string())
                        .attr("change", "removed")
                        .text(&todo.content);
                    elm = elm.append(todo_elm);
                }

                forge_domain::ToolOutput::text(elm)
            }
            ToolOperation::TodoRead { output } => {
                let mut elm = Element::new("todos").attr("count", output.len());

                for todo in output {
                    let todo_elm = Element::new("todo")
                        .attr("status", todo.status.to_string())
                        .text(&todo.content);
                    elm = elm.append(todo_elm);
                }

                forge_domain::ToolOutput::text(elm)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::path::PathBuf;

    use forge_domain::{FSRead, FSReadRange, FileInfo, ToolValue};

    use super::*;
    use crate::{Content, Match, MatchResult};

    fn fixture_environment() -> Environment {
        use fake::{Fake, Faker};
        let fixture: Environment = Faker.fake();
        fixture.cwd(PathBuf::from("/projects/test")) // Set deterministic cwd to avoid flaky path formatting
    }

    fn fixture_config() -> ForgeConfig {
        let max_bytes: f64 = 250.0 * 1024.0; // 250 KB
        ForgeConfig {
            max_search_lines: 25,
            max_search_result_bytes: max_bytes.ceil() as usize,
            max_fetch_chars: 55,
            max_read_lines: 10,
            max_stdout_prefix_lines: 10,
            max_stdout_suffix_lines: 10,
            max_stdout_line_chars: 2000,
            max_line_chars: 100,
            max_file_size_bytes: 256 << 10, // 256 KiB
            ..ForgeConfig::default()
        }
    }

    fn to_value(output: forge_domain::ToolOutput) -> String {
        let values = output.values;
        let mut result = String::new();
        values.into_iter().for_each(|value| match value {
            ToolValue::Text(txt) => {
                writeln!(result, "{}", txt).unwrap();
            }
            ToolValue::Image(image) => {
                writeln!(result, "Image with mime type: {}", image.mime_type()).unwrap();
            }
            ToolValue::Empty => {
                writeln!(result, "Empty value").unwrap();
            }
            ToolValue::AI { value, .. } => {
                writeln!(result, "{}", value).unwrap();
            }
        });

        result
    }

    /// Creates test syntax errors for testing purposes
    fn test_syntax_errors(errors: Vec<(u32, u32, &str)>) -> Vec<forge_domain::SyntaxError> {
        use forge_domain::SyntaxError;

        errors
            .into_iter()
            .map(|(line, column, message)| SyntaxError {
                line,
                column,
                message: message.to_string(),
            })
            .collect()
    }

    #[test]
    fn test_fs_read_basic() {
        let content = "Hello, world!\nThis is a test file.";
        let hash = crate::compute_hash(content);
        let fixture = ToolOperation::FsRead {
            input: FSRead {
                file_path: "/home/user/test.txt".to_string(),
                range: None,
                show_line_numbers: true,
            },
            output: ReadOutput {
                content: Content::file(content),
                info: FileInfo::new(1, 2, 2, hash),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Read,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_read_basic_special_chars() {
        let content = "struct Foo<T>{ name: T }";
        let hash = crate::compute_hash(content);
        let fixture = ToolOperation::FsRead {
            input: FSRead {
                file_path: "/home/user/test.txt".to_string(),
                range: None,
                show_line_numbers: true,
            },
            output: ReadOutput {
                content: Content::file(content),
                info: FileInfo::new(1, 1, 1, hash),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Read,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_read_with_explicit_range() {
        let content = "Line 1\nLine 2\nLine 3";
        let hash = crate::compute_hash(content);
        let fixture = ToolOperation::FsRead {
            input: FSRead {
                file_path: "/home/user/test.txt".to_string(),
                range: Some(FSReadRange { start_line: Some(2), end_line: Some(3) }),
                show_line_numbers: true,
            },
            output: ReadOutput {
                content: Content::file(content),
                info: FileInfo::new(2, 3, 5, hash),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Read,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_read_with_truncation_path() {
        let content = "Truncated content";
        let hash = crate::compute_hash(content);
        let fixture = ToolOperation::FsRead {
            input: FSRead {
                file_path: "/home/user/large_file.txt".to_string(),
                range: None,
                show_line_numbers: true,
            },
            output: ReadOutput {
                content: Content::file(content),
                info: FileInfo::new(1, 100, 200, hash),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let truncation_path =
            TempContentFiles::default().stdout(PathBuf::from("/tmp/truncated_content.txt"));

        let actual = fixture.into_tool_output(
            ToolKind::Read,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    fn change(operation: ToolOperation) -> Option<FileChange> {
        match operation.to_change(Path::new("/work")) {
            Some(ChatResponse::FileChanged(change)) => Some(change),
            None => None,
            other => panic!("Unexpected event: {other:?}"),
        }
    }

    #[test]
    fn test_change_of_a_written_and_a_patched_file() {
        let error = forge_domain::SyntaxError { line: 1, column: 2, message: "bad".to_string() };
        let write = ToolOperation::FsWrite {
            input: forge_domain::FSWrite {
                file_path: "src/../a.rs".to_string(),
                content: "new\n".to_string(),
                overwrite: true,
            },
            output: FsWriteOutput {
                path: "/work/a.rs".to_string(),
                before: Some("old\r\n".to_string()),
                after: "new\r\n".to_string(),
                errors: vec![error.clone()],
                content_hash: String::new(),
            },
        };
        let patch = |before: &str, after: &str| ToolOperation::FsPatch {
            input: FSPatch { file_path: "/work/b.rs".to_string(), ..Default::default() },
            output: PatchOutput {
                errors: vec![],
                before: before.to_string(),
                after: after.to_string(),
                content_hash: String::new(),
            },
        };

        let actual = [write, patch("a", "b"), patch("a", "a")].map(change);

        let expected = [
            Some(
                FileChange::new("/work/a.rs")
                    .before("old\r\n")
                    .after("new\r\n")
                    .errors(vec![error]),
            ),
            Some(FileChange::new("/work/b.rs").before("a").after("b")),
            None,
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_change_of_a_created_and_a_deleted_file() {
        let undo = |before: Option<&str>, after: Option<&str>| ToolOperation::FsUndo {
            input: FSUndo { path: "a.rs".to_string() },
            output: FsUndoOutput {
                before_undo: before.map(str::to_string),
                after_undo: after.map(str::to_string),
            },
        };
        let remove = ToolOperation::FsRemove {
            input: FSRemove { path: "a.rs".to_string() },
            output: FsRemoveOutput { content: "old".to_string() },
        };
        let plan = ToolOperation::PlanCreate {
            input: PlanCreate {
                plan_name: "p".to_string(),
                version: "v1".to_string(),
                content: "# Plan".to_string(),
            },
            output: PlanCreateOutput { path: PathBuf::from("/work/p.md"), before: None },
        };

        let actual = [
            remove,
            undo(Some("new"), None),
            undo(None, Some("old")),
            undo(None, None),
            plan,
        ]
        .map(change);

        let file = || FileChange::new("/work/a.rs");
        let expected = [
            Some(file().before("old")),
            Some(file().before("new")),
            Some(file().after("old")),
            None,
            Some(FileChange::new("/work/p.md").after("# Plan")),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_fs_create_basic() {
        let content = "Hello, world!";
        let fixture = ToolOperation::FsWrite {
            input: forge_domain::FSWrite {
                file_path: "/home/user/new_file.txt".to_string(),
                content: content.to_string(),
                overwrite: false,
            },
            output: FsWriteOutput {
                path: "/home/user/new_file.txt".to_string(),
                before: None,
                after: content.to_string(),
                errors: vec![],
                content_hash: compute_hash(content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Write,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_create_overwrite() {
        let content = "New content for the file";
        let fixture = ToolOperation::FsWrite {
            input: forge_domain::FSWrite {
                file_path: "/home/user/existing_file.txt".to_string(),
                content: content.to_string(),
                overwrite: true,
            },
            output: FsWriteOutput {
                path: "/home/user/existing_file.txt".to_string(),
                before: Some("Old content".to_string()),
                after: content.to_string(),
                errors: vec![],
                content_hash: compute_hash(content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Write,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_no_truncation() {
        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "echo hello".to_string(),
                    stdout: "hello\nworld".to_string(),
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Write,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_stdout_truncation_only() {
        // Create stdout with more lines than the truncation limit
        let mut stdout_lines = Vec::new();
        for i in 1..=25 {
            stdout_lines.push(format!("stdout line {}", i));
        }
        let stdout = stdout_lines.join("\n");

        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "long_command".to_string(),
                    stdout,
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let truncation_path =
            TempContentFiles::default().stdout(PathBuf::from("/tmp/stdout_content.txt"));
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_stderr_truncation_only() {
        // Create stderr with more lines than the truncation limit
        let mut stderr_lines = Vec::new();
        for i in 1..=25 {
            stderr_lines.push(format!("stderr line {}", i));
        }
        let stderr = stderr_lines.join("\n");

        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "error_command".to_string(),
                    stdout: "".to_string(),
                    stderr,
                    exit_code: Some(1),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let truncation_path =
            TempContentFiles::default().stderr(PathBuf::from("/tmp/stderr_content.txt"));
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_both_stdout_stderr_truncation() {
        // Create both stdout and stderr with more lines than the truncation
        // limit
        let mut stdout_lines = Vec::new();
        for i in 1..=25 {
            stdout_lines.push(format!("stdout line {}", i));
        }
        let stdout = stdout_lines.join("\n");

        let mut stderr_lines = Vec::new();
        for i in 1..=30 {
            stderr_lines.push(format!("stderr line {}", i));
        }
        let stderr = stderr_lines.join("\n");

        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "complex_command".to_string(),
                    stdout,
                    stderr,
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let truncation_path = TempContentFiles::default()
            .stdout(PathBuf::from("/tmp/stdout_content.txt"))
            .stderr(PathBuf::from("/tmp/stderr_content.txt"));
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_exact_boundary_stdout() {
        // Create stdout with exactly the truncation limit (prefix + suffix = 20
        // lines)
        let mut stdout_lines = Vec::new();
        for i in 1..=20 {
            stdout_lines.push(format!("stdout line {}", i));
        }
        let stdout = stdout_lines.join("\n");

        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "boundary_command".to_string(),
                    stdout,
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_single_line_each() {
        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "simple_command".to_string(),
                    stdout: "single stdout line".to_string(),
                    stderr: "single stderr line".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_empty_streams() {
        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "silent_command".to_string(),
                    stdout: "".to_string(),
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_output_line_number_calculation() {
        // Test specific line number calculations for 1-based indexing
        let mut stdout_lines = Vec::new();
        for i in 1..=15 {
            stdout_lines.push(format!("stdout {}", i));
        }
        let stdout = stdout_lines.join("\n");

        let mut stderr_lines = Vec::new();
        for i in 1..=12 {
            stderr_lines.push(format!("stderr {}", i));
        }
        let stderr = stderr_lines.join("\n");

        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "line_test_command".to_string(),
                    stdout,
                    stderr,
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let truncation_path = TempContentFiles::default()
            .stdout(PathBuf::from("/tmp/stdout_content.txt"))
            .stderr(PathBuf::from("/tmp/stderr_content.txt"));
        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_output() {
        // Create a large number of search matches to trigger truncation
        let mut matches = Vec::new();
        let total_lines = 50;
        for i in 1..=total_lines {
            matches.push(Match {
                path: "/home/user/project/foo.txt".to_string(),
                result: Some(MatchResult::Found {
                    line: format!("Match line {}: Test", i),
                    line_number: Some(i),
                }),
            });
        }

        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                glob: Some("*.txt".to_string()),
                ..Default::default()
            },
            output: Some(SearchResult { matches, ..Default::default() }),
        };

        let env = fixture_environment(); // max_search_lines is 25
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_unreadable_files() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                ..Default::default()
            },
            output: Some(SearchResult { unreadable_files: 2, ..Default::default() }),
        };

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &fixture_environment(),
            &fixture_config(),
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_max_output() {
        // Create a large number of search matches to trigger truncation
        let mut matches = Vec::new();
        let total_lines = 50; // Total lines found.
        for i in 1..=total_lines {
            matches.push(Match {
                path: "/home/user/project/foo.txt".to_string(),
                result: Some(MatchResult::Found {
                    line: format!("Match line {}: Test", i),
                    line_number: Some(i),
                }),
            });
        }

        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                glob: Some("*.txt".to_string()),
                ..Default::default()
            },
            output: Some(SearchResult { matches, ..Default::default() }),
        };

        let env = fixture_environment();
        let mut config = fixture_config();
        // Total lines found are 50, but we limit to 10 for this test
        config.max_search_lines = 10;

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_min_lines_but_max_line_length() {
        // Create a large number of search matches to trigger truncation
        let mut matches = Vec::new();
        let total_lines = 50; // Total lines found.
        for i in 1..=total_lines {
            matches.push(Match {
                path: "/home/user/project/foo.txt".to_string(),
                result: Some(MatchResult::Found {
                    line: format!("Match line {}: {}", i, "AB".repeat(50)),
                    line_number: Some(i),
                }),
            });
        }

        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                glob: Some("*.txt".to_string()),
                ..Default::default()
            },
            output: Some(SearchResult { matches, ..Default::default() }),
        };

        let env = fixture_environment();
        let mut config = fixture_config();
        // Total lines found are 50, but we limit to 20 for this test
        config.max_search_lines = 20;
        let max_bytes: f64 = 0.001 * 1024.0 * 1024.0;
        config.max_search_result_bytes = max_bytes.ceil() as usize; // limit to 0.001 MB

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_very_lengthy_one_line_match() {
        let mut matches = Vec::new();
        let total_lines = 1; // Total lines found.
        for i in 1..=total_lines {
            matches.push(Match {
                path: "/home/user/project/foo.txt".to_string(),
                result: Some(MatchResult::Found {
                    line: format!(
                        "Match line {}: {}",
                        i,
                        "abcdefghijklmnopqrstuvwxyz".repeat(40)
                    ),
                    line_number: Some(i),
                }),
            });
        }

        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                glob: Some("*.txt".to_string()),
                ..Default::default()
            },
            output: Some(SearchResult { matches, ..Default::default() }),
        };

        let env = fixture_environment();
        let mut config = fixture_config();
        // Total lines found are 50, but we limit to 20 for this test
        config.max_search_lines = 20;
        let max_bytes: f64 = 0.001 * 1024.0 * 1024.0;
        config.max_search_result_bytes = max_bytes.ceil() as usize; // limit to 0.001 MB

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_no_matches() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/empty_project".to_string()),
                pattern: "nonexistent".to_string(),
                ..Default::default()
            },
            output: None,
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_create_with_warning() {
        let content = "Content with warning";
        let fixture = ToolOperation::FsWrite {
            input: forge_domain::FSWrite {
                file_path: "/home/user/file_with_warning.txt".to_string(),
                content: content.to_string(),
                overwrite: false,
            },
            output: FsWriteOutput {
                path: "/home/user/file_with_warning.txt".to_string(),
                before: None,
                after: content.to_string(),
                errors: test_syntax_errors(vec![(10, 5, "Syntax error on line 10")]),
                content_hash: compute_hash(content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Write,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_create_with_warning_xml_tags() {
        let content = "Content with warning";
        let fixture = ToolOperation::FsWrite {
            input: forge_domain::FSWrite {
                file_path: "/home/user/file_with_warning.txt".to_string(),
                content: content.to_string(),
                overwrite: false,
            },
            output: FsWriteOutput {
                path: "/home/user/file_with_warning.txt".to_string(),
                before: None,
                after: content.to_string(),
                errors: test_syntax_errors(vec![
                    (10, 5, "Syntax error on line 10"),
                    (20, 15, "Missing semicolon"),
                ]),
                content_hash: compute_hash(content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Write,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_remove_success() {
        let fixture = ToolOperation::FsRemove {
            input: forge_domain::FSRemove { path: "/home/user/file_to_delete.txt".to_string() },
            output: FsRemoveOutput { content: "content".to_string() },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Remove,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_results() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "Hello".to_string(),
                glob: Some("*.txt".to_string()),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "file1.txt".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(1),
                            line: "Hello world".to_string(),
                        }),
                    },
                    Match {
                        path: "file2.txt".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(3),
                            line: "Hello universe".to_string(),
                        }),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_offset() {
        // Create 50 matches to test offset and pagination
        let mut matches = Vec::new();
        let total_lines = 50;
        for i in 1..=total_lines {
            matches.push(Match {
                path: "/home/user/project/foo.txt".to_string(),
                result: Some(MatchResult::Found {
                    line: format!("Match line {}: Test", i),
                    line_number: Some(i),
                }),
            });
        }

        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "search".to_string(),
                glob: Some("*.txt".to_string()),
                offset: Some(10),     // Skip first 10 matches
                head_limit: Some(15), // Take 15 matches after offset
                ..Default::default()
            },
            output: Some(SearchResult { matches, ..Default::default() }),
        };

        let env = fixture_environment(); // max_search_lines is 25
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_files_with_matches_mode() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "test".to_string(),
                output_mode: Some(forge_domain::OutputMode::FilesWithMatches),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "/home/user/project/file1.rs".to_string(),
                        result: Some(MatchResult::FileMatch),
                    },
                    Match {
                        path: "/home/user/project/file2.rs".to_string(),
                        result: Some(MatchResult::FileMatch),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_count_mode() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "test".to_string(),
                output_mode: Some(forge_domain::OutputMode::Count),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "/home/user/project/file1.rs".to_string(),
                        result: Some(MatchResult::Count { count: 5 }),
                    },
                    Match {
                        path: "/home/user/project/file2.rs".to_string(),
                        result: Some(MatchResult::Count { count: 3 }),
                    },
                    Match {
                        path: "/home/user/project/file3.rs".to_string(),
                        result: Some(MatchResult::Count { count: 12 }),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_context_lines() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "MATCH".to_string(),
                context: Some(2), // 2 lines before and after
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![Match {
                    path: "/home/user/project/test.txt".to_string(),
                    result: Some(MatchResult::ContextMatch {
                        line_number: Some(10),
                        line: "This is the MATCH line".to_string(),
                        before_context: vec![
                            "line 8 before context".to_string(),
                            "line 9 before context".to_string(),
                        ],
                        after_context: vec![
                            "line 11 after context".to_string(),
                            "line 12 after context".to_string(),
                        ],
                    }),
                }],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_before_context() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "ERROR".to_string(),
                before_context: Some(3), // 3 lines before
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![Match {
                    path: "/home/user/project/log.txt".to_string(),
                    result: Some(MatchResult::ContextMatch {
                        line_number: Some(50),
                        line: "ERROR: Something went wrong".to_string(),
                        before_context: vec![
                            "line 47: INFO startup".to_string(),
                            "line 48: DEBUG processing".to_string(),
                            "line 49: WARN slow operation".to_string(),
                        ],
                        after_context: vec![],
                    }),
                }],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_after_context() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "TODO".to_string(),
                after_context: Some(2), // 2 lines after
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![Match {
                    path: "/home/user/project/src/main.rs".to_string(),
                    result: Some(MatchResult::ContextMatch {
                        line_number: Some(15),
                        line: "// TODO: Implement this feature".to_string(),
                        before_context: vec![],
                        after_context: vec![
                            "fn main() {".to_string(),
                            "    println!(\"Hello\");".to_string(),
                        ],
                    }),
                }],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_without_line_numbers() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "function".to_string(),
                show_line_numbers: Some(false),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "/home/user/project/app.js".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: None, // No line number when disabled
                            line: "function doSomething() {".to_string(),
                        }),
                    },
                    Match {
                        path: "/home/user/project/utils.js".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: None,
                            line: "function helper() {".to_string(),
                        }),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_with_file_type() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "class".to_string(),
                file_type: Some("py".to_string()), // Python files only
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "/home/user/project/models.py".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(1),
                            line: "class User:".to_string(),
                        }),
                    },
                    Match {
                        path: "/home/user/project/views.py".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(5),
                            line: "class HomeView:".to_string(),
                        }),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_case_insensitive() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "error".to_string(),
                case_insensitive: Some(true),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![
                    Match {
                        path: "/home/user/project/log.txt".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(10),
                            line: "ERROR: Connection failed".to_string(),
                        }),
                    },
                    Match {
                        path: "/home/user/project/log.txt".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(15),
                            line: "error in processing".to_string(),
                        }),
                    },
                    Match {
                        path: "/home/user/project/log.txt".to_string(),
                        result: Some(MatchResult::Found {
                            line_number: Some(20),
                            line: "Error: Invalid input".to_string(),
                        }),
                    },
                ],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_multiline_pattern() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "struct.*\\{.*field".to_string(),
                multiline: Some(true),
                ..Default::default()
            },
            output: Some(SearchResult {
                matches: vec![Match {
                    path: "/home/user/project/types.rs".to_string(),
                    result: Some(MatchResult::Found {
                        line_number: Some(10),
                        line: "struct User {\n    field: String".to_string(),
                    }),
                }],
                ..Default::default()
            }),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_search_no_results() {
        let fixture = ToolOperation::FsSearch {
            input: forge_domain::FSSearch {
                path: Some("/home/user/project".to_string()),
                pattern: "NonExistentPattern".to_string(),
                ..Default::default()
            },
            output: None,
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::FsSearch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_patch_basic() {
        let after_content = "Hello universe\nThis is a test";
        let fixture = ToolOperation::FsPatch {
            input: forge_domain::FSPatch {
                file_path: "/home/user/test.txt".to_string(),
                old_string: "world".to_string(),
                new_string: "universe".to_string(),
                replace_all: false,
            },
            output: PatchOutput {
                errors: vec![],
                before: "Hello world\nThis is a test".to_string(),
                after: after_content.to_string(),
                content_hash: compute_hash(after_content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Patch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_patch_with_warning() {
        let after_content = "line1\nnew line\nline2";
        let fixture = ToolOperation::FsPatch {
            input: forge_domain::FSPatch {
                file_path: "/home/user/large_file.txt".to_string(),
                old_string: "line1".to_string(),
                new_string: "\nnew line".to_string(),
                replace_all: false,
            },
            output: PatchOutput {
                errors: test_syntax_errors(vec![(5, 10, "Invalid syntax")]),
                before: "line1\nline2".to_string(),
                after: after_content.to_string(),
                content_hash: compute_hash(after_content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Patch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_patch_with_warning_special_chars() {
        let after_content = "line1\nnew line\nline2";
        let fixture = ToolOperation::FsPatch {
            input: forge_domain::FSPatch {
                file_path: "/home/user/test.zsh".to_string(),
                old_string: "line1".to_string(),
                new_string: "\nnew line".to_string(),
                replace_all: false,
            },
            output: PatchOutput {
                errors: test_syntax_errors(vec![
                    (
                        22,
                        1,
                        r#"Syntax error at 'function dim() { echo "${_DIM}${1}${RESET}"'"#,
                    ),
                    (25, 5, "Unexpected token"),
                    (30, 10, "Missing closing brace"),
                ]),
                before: "line1\nline2".to_string(),
                after: after_content.to_string(),
                content_hash: compute_hash(after_content),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Patch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_undo_no_changes() {
        let fixture = ToolOperation::FsUndo {
            input: forge_domain::FSUndo { path: "/home/user/unchanged_file.txt".to_string() },
            output: FsUndoOutput { before_undo: None, after_undo: None },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Undo,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_undo_file_created() {
        let fixture = ToolOperation::FsUndo {
            input: forge_domain::FSUndo { path: "/home/user/new_file.txt".to_string() },
            output: FsUndoOutput {
                before_undo: None,
                after_undo: Some("New file content\nLine 2\nLine 3".to_string()),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Undo,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_undo_file_removed() {
        let fixture = ToolOperation::FsUndo {
            input: forge_domain::FSUndo { path: "/home/user/deleted_file.txt".to_string() },
            output: FsUndoOutput {
                before_undo: Some(
                    "Original file content\nThat was deleted\nDuring undo".to_string(),
                ),
                after_undo: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Undo,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_undo_file_restored() {
        let fixture = ToolOperation::FsUndo {
            input: forge_domain::FSUndo { path: "/home/user/restored_file.txt".to_string() },
            output: FsUndoOutput {
                before_undo: Some("Original content\nBefore changes".to_string()),
                after_undo: Some("Modified content\nAfter restoration".to_string()),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Undo,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_fs_undo_success() {
        let fixture = ToolOperation::FsUndo {
            input: forge_domain::FSUndo { path: "/home/user/test.txt".to_string() },
            output: FsUndoOutput {
                before_undo: Some("ABC".to_string()),
                after_undo: Some("PQR".to_string()),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Undo,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_net_fetch_success() {
        let fixture = ToolOperation::NetFetch {
            input: forge_domain::NetFetch {
                url: "https://example.com".to_string(),
                raw: Some(false),
            },
            output: HttpResponse {
                content: "# Example Website\n\nThis is some content from a website.".to_string(),
                code: 200,
                context: ResponseContext::Raw,
                content_type: "text/plain".to_string(),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Fetch,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_net_fetch_truncated() {
        let env = fixture_environment();
        let config = fixture_config();
        let truncated_content = "Truncated Content".to_string();
        let long_content = format!(
            "{}{}",
            "A".repeat(config.max_fetch_chars),
            truncated_content
        );
        let fixture = ToolOperation::NetFetch {
            input: forge_domain::NetFetch {
                url: "https://example.com/large-page".to_string(),
                raw: Some(false),
            },
            output: HttpResponse {
                content: long_content,
                code: 200,
                context: ResponseContext::Parsed,
                content_type: "text/html".to_string(),
            },
        };

        let truncation_path =
            TempContentFiles::default().stdout(PathBuf::from("/tmp/forge_fetch_abc123.txt"));

        let actual = fixture.into_tool_output(
            ToolKind::Fetch,
            truncation_path,
            &env,
            &config,
            &mut Metrics::default(),
        );

        // make sure that the content is truncated
        assert!(
            !actual
                .values
                .first()
                .unwrap()
                .as_str()
                .unwrap()
                .ends_with(&truncated_content)
        );
        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_success() {
        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "ls -la".to_string(),
                    stdout: "total 8\ndrwxr-xr-x  2 user user 4096 Jan  1 12:00 .\ndrwxr-xr-x 10 user user 4096 Jan  1 12:00 ..".to_string(),
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: None,
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_shell_with_description() {
        let fixture = ToolOperation::Shell {
            output: ShellOutput {
                output: forge_domain::CommandOutput {
                    command: "git status".to_string(),
                    stdout: "On branch main\nnothing to commit, working tree clean".to_string(),
                    stderr: "".to_string(),
                    exit_code: Some(0),
                },
                shell: "/bin/bash".to_string(),
                description: Some("Shows working tree status".to_string()),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Shell,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_follow_up_with_question() {
        let fixture = ToolOperation::FollowUp {
            output: Some("Which file would you like to edit?".to_string()),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Followup,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_ask_user_results() {
        let env = fixture_environment();
        let config = fixture_config();
        let fixture = [
            UserAnswer::Answered("SQLite".to_string()),
            UserAnswer::Cancelled,
            UserAnswer::Unavailable,
        ];

        let actual = fixture.map(|output| {
            ToolOperation::AskUser { output }.into_tool_output(
                ToolKind::AskUser,
                TempContentFiles::default(),
                &env,
                &config,
                &mut Metrics::default(),
            )
        });

        let expected = [
            "<feedback>SQLite</feedback>".to_string(),
            "<interrupted>No feedback provided</interrupted>".to_string(),
            format!("<nobody_can_answer>{NOBODY_CAN_ANSWER}</nobody_can_answer>"),
        ]
        .map(forge_domain::ToolOutput::text);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_worktree_results() {
        let env = fixture_environment();
        let config = fixture_config();
        let worktree = ActiveWorktree::new("/work/app-feat", "feat", "/work/app");
        let uncommitted = (0..22).map(|n| format!(" M {n}.txt")).collect();
        let losses = WorktreeLosses::default().uncommitted(vec!["?? new.txt".to_string()]);
        let fixture = [
            WorktreeOutput::Created(CreatedWorktree { worktree: worktree.clone(), uncommitted }),
            WorktreeOutput::Created(CreatedWorktree {
                worktree: worktree.clone(),
                uncommitted: vec![],
            }),
            WorktreeOutput::Removed(worktree.clone()),
            WorktreeOutput::Kept(worktree, losses),
        ];

        let actual = fixture
            .map(|output| {
                to_value(ToolOperation::Worktree { output }.into_tool_output(
                    ToolKind::Worktree,
                    TempContentFiles::default(),
                    &env,
                    &config,
                    &mut Metrics::default(),
                ))
            })
            .join("\n");

        insta::assert_snapshot!(actual);
    }

    #[test]
    fn test_follow_up_no_question() {
        let fixture = ToolOperation::FollowUp { output: None };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Followup,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_skill_operation() {
        let fixture = ToolOperation::Skill {
            output: forge_domain::Skill::new(
                "test-skill",
                "This is a test skill command with instructions",
                "A test skill for demonstration",
            )
            .path("/home/user/.forge/skills/test-skill")
            .resources(vec![
                PathBuf::from("/home/user/.forge/skills/test-skill/resource1.txt"),
                PathBuf::from("/home/user/.forge/skills/test-skill/resource2.md"),
            ]),
        };

        let env = fixture_environment();
        let config = fixture_config();

        let actual = fixture.into_tool_output(
            ToolKind::Skill,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        insta::assert_snapshot!(to_value(actual));
    }

    #[test]
    fn test_skill_operation_resource_path_with_space() {
        let fixture = ToolOperation::Skill {
            output: forge_domain::Skill::new("create-plan", "Run the script", "Create a plan")
                .resources(vec![PathBuf::from("/home/a user/scripts/validate-plan.sh")]),
        };

        let actual = to_value(fixture.into_tool_output(
            ToolKind::Skill,
            TempContentFiles::default(),
            &fixture_environment(),
            &fixture_config(),
            &mut Metrics::default(),
        ));

        // The agent copies this path into a shell command, so it has to stay as
        // it is
        let expected = "<resource>/home/a user/scripts/validate-plan.sh</resource>";
        assert!(actual.contains(expected), "{actual}");
    }

    #[test]
    fn test_fs_read_image_with_vision_model() {
        use forge_domain::Image;

        let fixture = ToolOperation::FsRead {
            input: FSRead {
                file_path: "/home/user/test.png".to_string(),
                range: None,
                show_line_numbers: true,
            },
            output: ReadOutput {
                content: Content::image(Image::new_base64(
                    "base64_image_data".to_string(),
                    "image/png",
                )),
                info: FileInfo::new(1, 1, 1, "hash123".to_string()),
            },
        };

        let env = fixture_environment();
        let config = fixture_config();
        let actual = fixture.into_tool_output(
            ToolKind::Read,
            TempContentFiles::default(),
            &env,
            &config,
            &mut Metrics::default(),
        );

        // Should return image content
        assert!(!actual.values.is_empty(), "Expected non-empty output");
        match &actual.values[0] {
            forge_domain::ToolValue::Image(_) => (), // Expected
            _ => panic!("Expected image output for vision model"),
        }
    }
}
