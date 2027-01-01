use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow};
use bstr::ByteSlice;
use forge_app::{
    FileInfoInfra, FileVisitorInfra, FsSearchService, Match, MatchResult, SearchResult,
};
use forge_domain::{FSSearch, OutputMode};
use grep_matcher::Matcher;
use grep_regex::{ErrorKind, RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::{Bytes, Lossy};
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use ignore::overrides::{Override, OverrideBuilder};
use ignore::types::{Types, TypesBuilder};

/// Longest part of a line in a result
const MAX_LINE_CHARS: usize = 500;

/// A powerful search tool built on grep-matcher and grep-searcher crates.
/// Supports regex patterns, file type filtering, output modes, context lines,
/// and multiline matching.
pub struct ForgeFsSearch<W> {
    infra: Arc<W>,
}

impl<W> ForgeFsSearch<W> {
    pub fn new(infra: Arc<W>) -> Self {
        Self { infra }
    }
}

#[async_trait::async_trait]
impl<W: FileVisitorInfra + FileInfoInfra> FsSearchService for ForgeFsSearch<W> {
    async fn search(&self, params: FSSearch) -> anyhow::Result<Option<SearchResult>> {
        let search_path = params
            .path
            .as_ref()
            .map(PathBuf::from)
            .context("The search has no path")?;

        // Validate path exists
        if !self.infra.exists(&search_path).await? {
            return Err(anyhow!("Path does not exist: {}", search_path.display()));
        }

        let matcher = build_matcher(&params)?;
        let filter = Arc::new(FileFilter::new(&search_path, &params)?);

        // As in ripgrep, the filters do not apply to a file that is named
        // itself, and a zero byte does not hide its matches
        let is_single_file = self.infra.is_file(&search_path).await?;
        if is_single_file && self.infra.is_binary(&search_path).await? {
            return Ok(None);
        }

        let root = Arc::new(search_path.clone());
        let params = Arc::new(params);
        let mut files = self
            .infra
            .visit_files(search_path, move || {
                let (root, params, filter) = (root.clone(), params.clone(), filter.clone());
                let matcher = matcher.clone();
                let mut searcher = build_searcher(&params);
                if !is_single_file {
                    searcher.set_binary_detection(BinaryDetection::quit(b'\0'));
                }

                move |path: &Path, content: &mut dyn Read| {
                    let relative_path = path.strip_prefix(root.as_path()).unwrap_or(path);
                    if !is_single_file && !filter.matches(relative_path) {
                        return None;
                    }
                    let result = search_file(&mut searcher, &matcher, path, content, &params);
                    let has_no_match = result.as_ref().is_ok_and(Vec::is_empty);
                    (!has_no_match).then(|| (path.to_path_buf(), result))
                }
            })
            .await?;
        files.sort_by(|(left, _), (right, _)| left.cmp(right));

        let mut matches = Vec::new();
        let mut unreadable_files = 0;
        for (path, result) in files {
            match result {
                Ok(found) => matches.extend(found),
                Err(error) if is_single_file => {
                    return Err(error.context(format!("Failed to read file '{}'", path.display())));
                }
                Err(error) => {
                    tracing::debug!(path = %path.display(), %error, "Skipped a file in the search");
                    unreadable_files += 1;
                }
            }
        }

        if matches.is_empty() && unreadable_files == 0 {
            Ok(None)
        } else {
            Ok(Some(SearchResult { matches, unreadable_files }))
        }
    }
}

/// Selects the files of a directory with the rules of `rg --glob` and
/// `rg --type`
struct FileFilter {
    globs: Override,
    types: Types,
}

impl FileFilter {
    fn new(dir: &Path, params: &FSSearch) -> anyhow::Result<Self> {
        let glob = params.glob.as_deref().unwrap_or_default();
        // Paths never start with `./`, so such a glob would match nothing
        let anchored = if glob.starts_with("./") || glob.starts_with("!./") {
            glob.replacen("./", "/", 1)
        } else {
            glob.to_string()
        };
        let mut globs = OverrideBuilder::new(dir);
        globs
            .add(&anchored)
            .with_context(|| format!("Invalid glob pattern: {glob}"))?;

        // Models send an empty string for a parameter that they do not use
        let file_type = params.file_type.as_deref().unwrap_or_default();
        let mut types = TypesBuilder::new();
        types.add_defaults();
        if !file_type.is_empty() {
            types.select(file_type);
        }

        Ok(Self {
            globs: globs
                .build()
                .with_context(|| format!("Invalid glob pattern: {glob}"))?,
            types: types
                .build()
                .with_context(|| format!("Failed to build type matcher for: {file_type}"))?,
        })
    }

    /// Checks a path relative to the searched directory. A glob that matches
    /// the file overrides the type, and a glob such as `!vendor` excludes
    /// everything below that directory.
    fn matches(&self, path: &Path) -> bool {
        let in_excluded_dir = path
            .ancestors()
            .skip(1)
            .any(|dir| self.globs.matched(dir, true).is_ignore());

        let glob = self.globs.matched(path, false);

        !in_excluded_dir
            && !glob.is_ignore()
            && (glob.is_whitelist() || !self.types.matched(path, false).is_ignore())
    }
}

/// Builds a regex matcher from search parameters
fn build_matcher(params: &FSSearch) -> anyhow::Result<RegexMatcher> {
    let mut builder = RegexMatcherBuilder::new();
    builder
        .case_insensitive(params.case_insensitive.unwrap_or(false))
        // `^` and `$` match at every line, as in ripgrep
        .multi_line(true);

    if params.multiline.unwrap_or(false) {
        builder.dot_matches_new_line(true);
    } else {
        builder.line_terminator(Some(b'\n'));
    }

    builder.build(&params.pattern).map_err(|error| {
        let hint = match error.kind() {
            ErrorKind::NotAllowed(_) => " (set multiline to true to match across lines)",
            _ => "",
        };
        anyhow!(error).context(format!("Invalid regex pattern{hint}: {}", params.pattern))
    })
}

/// Builds a searcher from search parameters
fn build_searcher(params: &FSSearch) -> Searcher {
    let before = params.context.or(params.before_context).unwrap_or(0);
    let after = params.context.or(params.after_context).unwrap_or(0);

    SearcherBuilder::new()
        // The sinks need the line number, also when it is not shown
        .line_number(true)
        .multi_line(params.multiline.unwrap_or(false))
        .before_context(before as usize)
        .after_context(after as usize)
        .build()
}

/// Searches the content of one file and returns its matches in the output mode
/// of the parameters
fn search_file(
    searcher: &mut Searcher,
    matcher: &RegexMatcher,
    path: &Path,
    content: &mut dyn Read,
    params: &FSSearch,
) -> anyhow::Result<Vec<Match>> {
    let path = path.to_string_lossy().to_string();
    let show_line_numbers = params.show_line_numbers.unwrap_or(true);
    let has_context = [params.context, params.before_context, params.after_context]
        .into_iter()
        .flatten()
        .any(|lines| lines > 0);
    let mut matches = Vec::new();

    match params
        .output_mode
        .as_ref()
        .unwrap_or(&OutputMode::FilesWithMatches)
    {
        OutputMode::FilesWithMatches => {
            searcher.search_reader(
                matcher,
                content,
                Bytes(|_, _| {
                    matches
                        .push(Match { path: path.clone(), result: Some(MatchResult::FileMatch) });
                    // One match is enough
                    Ok(false)
                }),
            )?;
        }
        OutputMode::Count => {
            let mut sink = CountSink { matcher, count: 0 };
            searcher.search_reader(matcher, content, &mut sink)?;
            let count = sink.count;
            if count > 0 {
                matches.push(Match { path, result: Some(MatchResult::Count { count }) });
            }
        }
        OutputMode::Content if has_context => {
            let mut sink = ContextSink::new(path, show_line_numbers, matcher);
            searcher.search_reader(matcher, content, &mut sink)?;
            matches = sink.matches;
        }
        OutputMode::Content => {
            searcher.search_reader(
                matcher,
                content,
                // With `multiline` a block can have several lines
                Lossy(|first_line, block| {
                    for (line_number, line) in (first_line as usize..).zip(block.lines()) {
                        matches.push(Match {
                            path: path.clone(),
                            result: Some(MatchResult::Found {
                                line_number: show_line_numbers.then_some(line_number),
                                line: shorten_line(line, matcher),
                            }),
                        });
                    }
                    Ok(true)
                }),
            )?;
        }
    }

    Ok(matches)
}

/// Counts the lines with a match, or with `multiline` the matches
struct CountSink<'a> {
    matcher: &'a RegexMatcher,
    count: usize,
}

impl Sink for CountSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if !searcher.multi_line_with_matcher(self.matcher) {
            self.count += 1;
            return Ok(true);
        }

        // The searcher joins adjacent matches to one block. An empty match
        // after the last line is not a match in a line.
        let block = mat.bytes_range_in_buffer();
        self.matcher
            .find_iter_at(mat.buffer(), block.start, |found| {
                let is_in_block = found.start() < block.end;
                self.count += usize::from(is_in_block);
                is_in_block
            })
            .map_err(std::io::Error::other)?;
        Ok(true)
    }
}

/// Collects matches with their context lines, which the sinks of grep-searcher
/// leave out.
///
/// The context before a match arrives before the match itself, and the context
/// after it arrives later.
struct ContextSink<'a> {
    path: String,
    show_line_numbers: bool,
    matcher: &'a RegexMatcher,
    matches: Vec<Match>,
    /// Context before the next match
    before_next: Vec<String>,
}

impl<'a> ContextSink<'a> {
    fn new(path: String, show_line_numbers: bool, matcher: &'a RegexMatcher) -> Self {
        Self {
            path,
            show_line_numbers,
            matcher,
            matches: Vec::new(),
            before_next: Vec::new(),
        }
    }
}

impl Sink for ContextSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        // With `multiline` a match can have several lines
        let line = mat
            .bytes()
            .to_str_lossy()
            .lines()
            .map(|line| shorten_line(line, self.matcher))
            .collect::<Vec<_>>()
            .join("\n");
        let line_number = mat.line_number().unwrap_or(0) as usize;

        self.matches.push(Match {
            path: self.path.clone(),
            result: Some(MatchResult::ContextMatch {
                line_number: self.show_line_numbers.then_some(line_number),
                line,
                before_context: std::mem::take(&mut self.before_next),
                after_context: Vec::new(),
            }),
        });

        Ok(true)
    }

    fn context(
        &mut self,
        _searcher: &Searcher,
        ctx: &SinkContext<'_>,
    ) -> Result<bool, Self::Error> {
        let line = shorten_line(&ctx.bytes().to_str_lossy(), self.matcher);

        match (ctx.kind(), self.matches.last_mut()) {
            (SinkContextKind::Before, _) => self.before_next.push(line),
            (
                SinkContextKind::After,
                Some(Match {
                    result: Some(MatchResult::ContextMatch { after_context, .. }),
                    ..
                }),
            ) => after_context.push(line),
            _ => {}
        }

        Ok(true)
    }
}

/// Removes the space at the end of a line and cuts a long line around its first
/// match, because one line of a minified file could fill the whole result
fn shorten_line(line: &str, matcher: &RegexMatcher) -> String {
    let trimmed = line.trim_end();
    let length = trimmed.chars().count();
    if length <= MAX_LINE_CHARS {
        return trimmed.to_string();
    }

    // The pattern can need the removed space, so search the whole line
    let match_start = matcher
        .find(line.as_bytes())
        .ok()
        .flatten()
        .map_or(0, |found| found.start());
    let before_match = trimmed
        .char_indices()
        .take_while(|(index, _)| *index < match_start)
        .count();
    let cut_before = before_match
        .saturating_sub(MAX_LINE_CHARS / 4)
        .min(length - MAX_LINE_CHARS);
    let cut_after = length - MAX_LINE_CHARS - cut_before;

    let mut shortened = String::new();
    if cut_before > 0 {
        shortened.push_str(&format!("[{cut_before} chars truncated]..."));
    }
    shortened.extend(trimmed.chars().skip(cut_before).take(MAX_LINE_CHARS));
    if cut_after > 0 {
        shortened.push_str(&format!("...[{cut_after} chars truncated]"));
    }
    shortened
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use forge_domain::{FSSearch, OutputMode};
    use pretty_assertions::assert_eq;
    use tokio::fs;

    use super::*;
    use crate::utils::TempDir;

    const UNREADABLE: &str = "unreadable.txt";

    // Mock infrastructure for testing
    #[derive(Default)]
    struct MockInfra;

    struct UnreadableContent;

    impl Read for UnreadableContent {
        fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        }
    }

    #[async_trait::async_trait]
    impl FileVisitorInfra for MockInfra {
        async fn visit_files<T, V, N>(
            &self,
            path: PathBuf,
            new_visitor: N,
        ) -> anyhow::Result<Vec<T>>
        where
            T: Send + 'static,
            V: FnMut(&Path, &mut dyn Read) -> Option<T> + Send + 'static,
            N: Fn() -> V + Send + 'static,
        {
            forge_walker::visit_files(path, move || {
                let mut visit = new_visitor();
                move |path: &Path, content: &mut dyn Read| {
                    if path.ends_with(UNREADABLE) {
                        visit(path, &mut UnreadableContent)
                    } else {
                        visit(path, content)
                    }
                }
            })
            .await
        }
    }

    #[async_trait::async_trait]
    impl FileInfoInfra for MockInfra {
        async fn is_file(&self, path: &Path) -> anyhow::Result<bool> {
            let metadata = tokio::fs::metadata(path).await;
            match metadata {
                Ok(meta) => Ok(meta.is_file()),
                Err(_) => Ok(false),
            }
        }

        async fn is_binary(&self, path: &Path) -> anyhow::Result<bool> {
            Ok(path.extension().is_some_and(|extension| extension == "exe"))
        }

        async fn exists(&self, path: &Path) -> anyhow::Result<bool> {
            Ok(tokio::fs::metadata(path).await.is_ok())
        }

        async fn file_size(&self, _path: &Path) -> anyhow::Result<u64> {
            unreachable!()
        }
    }

    async fn create_test_directory() -> anyhow::Result<TempDir> {
        let temp_dir = TempDir::new()?;

        fs::write(
            temp_dir.path().join("test.txt"),
            "hello world\ntest line\nfoo bar",
        )
        .await?;
        fs::write(temp_dir.path().join("other.txt"), "no match here").await?;
        fs::write(
            temp_dir.path().join("code.rs"),
            "fn test() {}\nfn main() {}",
        )
        .await?;
        fs::write(temp_dir.path().join("app.js"), "function test() {}").await?;

        Ok(temp_dir)
    }

    #[tokio::test]
    async fn test_basic_content_search() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        assert!(!result.matches.is_empty());
        // Should find matches in test.txt, code.rs, and app.js
        assert!(result.matches.len() >= 3);
    }

    #[tokio::test]
    async fn test_files_with_matches_mode() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::FilesWithMatches),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should return file paths only, no content
        assert!(
            result
                .matches
                .iter()
                .all(|m| m.result.is_some() && matches!(m.result, Some(MatchResult::FileMatch)))
        );
    }

    #[tokio::test]
    async fn test_count_mode() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Count),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should return counts
        assert!(
            result
                .matches
                .iter()
                .all(|m| matches!(m.result, Some(MatchResult::Count { count: _ })))
        );
    }

    #[tokio::test]
    async fn test_empty_file_type_treated_as_none() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            file_type: Some("".to_string()),
            output_mode: Some(OutputMode::FilesWithMatches),
            ..Default::default()
        };

        // Should not error - empty file_type should be treated as None
        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should match files across all types (not filtered)
        assert!(result.matches.len() >= 3);
    }

    #[tokio::test]
    async fn test_glob_filter() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            glob: Some("*.rs".to_string()),
            output_mode: Some(OutputMode::FilesWithMatches),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should only match .rs files
        assert!(result.matches.iter().all(|m| m.path.ends_with(".rs")));
    }

    #[tokio::test]
    async fn test_case_insensitive() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "HELLO".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            case_insensitive: Some(true),
            output_mode: Some(OutputMode::Content),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
    }

    #[tokio::test]
    async fn test_case_sensitive_default() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "HELLO".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        // Should not match because it's case-sensitive by default
        assert!(actual.is_none());
    }

    #[tokio::test]
    async fn test_line_numbers_enabled() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            show_line_numbers: Some(true),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should have line numbers
        assert!(
            result
                .matches
                .iter()
                .filter_map(|m| m.result.as_ref())
                .all(|r| matches!(r, MatchResult::Found { line_number: Some(_), .. }))
        );
    }

    #[tokio::test]
    async fn test_line_numbers_disabled() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "test".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            show_line_numbers: Some(false),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        // Should not have line numbers
        assert!(
            result
                .matches
                .iter()
                .filter_map(|m| m.result.as_ref())
                .all(|r| matches!(r, MatchResult::Found { line_number: None, .. }))
        );
    }

    #[tokio::test]
    async fn test_no_matches_returns_none() {
        let fixture = create_test_directory().await.unwrap();
        let params = FSSearch {
            pattern: "nonexistent_pattern_xyz".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_none());
    }

    #[tokio::test]
    async fn test_context_lines_both() {
        let fixture = TempDir::new().unwrap();
        fs::write(
            fixture.path().join("test.txt"),
            "line 1\nline 2\nline 3\nMATCH HERE\nline 5\nline 6\nline 7",
        )
        .await
        .unwrap();

        let params = FSSearch {
            pattern: "MATCH".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            context: Some(2), // 2 lines before and after
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        assert_eq!(result.matches.len(), 1);

        // Verify it's a ContextMatch with before and after context
        match &result.matches[0].result {
            Some(MatchResult::ContextMatch {
                line,
                before_context,
                after_context,
                line_number,
            }) => {
                assert_eq!(line, "MATCH HERE");
                assert_eq!(line_number, &Some(4));
                assert_eq!(before_context.len(), 2);
                assert_eq!(before_context[0], "line 2");
                assert_eq!(before_context[1], "line 3");
                assert_eq!(after_context.len(), 2);
                assert_eq!(after_context[0], "line 5");
                assert_eq!(after_context[1], "line 6");
            }
            _ => panic!("Expected ContextMatch, got {:?}", result.matches[0].result),
        }
    }

    #[tokio::test]
    async fn test_before_context_only() {
        let fixture = TempDir::new().unwrap();
        fs::write(
            fixture.path().join("test.txt"),
            "line 1\nline 2\nline 3\nMATCH HERE\nline 5\nline 6",
        )
        .await
        .unwrap();

        let params = FSSearch {
            pattern: "MATCH".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            before_context: Some(2), // 2 lines before only
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        assert_eq!(result.matches.len(), 1);

        match &result.matches[0].result {
            Some(MatchResult::ContextMatch { line, before_context, after_context, .. }) => {
                assert_eq!(line, "MATCH HERE");
                assert_eq!(before_context.len(), 2);
                assert_eq!(before_context[0], "line 2");
                assert_eq!(before_context[1], "line 3");
                assert_eq!(after_context.len(), 0); // No after context
            }
            _ => panic!("Expected ContextMatch"),
        }
    }

    #[tokio::test]
    async fn test_after_context_only() {
        let fixture = TempDir::new().unwrap();
        fs::write(
            fixture.path().join("test.txt"),
            "line 1\nline 2\nMATCH HERE\nline 4\nline 5\nline 6",
        )
        .await
        .unwrap();

        let params = FSSearch {
            pattern: "MATCH".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            after_context: Some(2), // 2 lines after only
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        assert_eq!(result.matches.len(), 1);

        match &result.matches[0].result {
            Some(MatchResult::ContextMatch { line, before_context, after_context, .. }) => {
                assert_eq!(line, "MATCH HERE");
                assert_eq!(before_context.len(), 0); // No before context
                assert_eq!(after_context.len(), 2);
                assert_eq!(after_context[0], "line 4");
                assert_eq!(after_context[1], "line 5");
            }
            _ => panic!("Expected ContextMatch"),
        }
    }

    #[tokio::test]
    async fn test_no_context_returns_found() {
        let fixture = TempDir::new().unwrap();
        fs::write(
            fixture.path().join("test.txt"),
            "line 1\nMATCH HERE\nline 3",
        )
        .await
        .unwrap();

        let params = FSSearch {
            pattern: "MATCH".to_string(),
            path: Some(fixture.path().to_string_lossy().to_string()),
            output_mode: Some(OutputMode::Content),
            // No context specified
            ..Default::default()
        };

        let actual = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await
            .unwrap();

        assert!(actual.is_some());
        let result = actual.unwrap();
        assert_eq!(result.matches.len(), 1);

        // Should be Found, not ContextMatch when no context is requested
        match &result.matches[0].result {
            Some(MatchResult::Found { line, .. }) => {
                assert_eq!(line, "MATCH HERE");
            }
            _ => panic!("Expected Found, got {:?}", result.matches[0].result),
        }
    }

    /// Creates a directory with the files, given as relative path and content
    fn fixture_files(files: &[(&str, &[u8])]) -> anyhow::Result<TempDir> {
        let dir = TempDir::new()?;
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().context("No parent directory")?)?;
            std::fs::write(path, content)?;
        }
        Ok(dir)
    }

    /// Searches the directory and returns the result with relative paths
    async fn search(dir: &TempDir, params: FSSearch) -> anyhow::Result<Option<SearchResult>> {
        let path = dir.path().join(params.path.unwrap_or_default());
        let params = FSSearch { path: Some(path.to_string_lossy().to_string()), ..params };
        let result = ForgeFsSearch::new(Arc::new(MockInfra))
            .search(params)
            .await?;

        Ok(result.map(|mut result| {
            for item in &mut result.matches {
                item.path = Path::new(&item.path)
                    .strip_prefix(dir.path())
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
            }
            result
        }))
    }

    async fn search_paths(dir: &TempDir, params: FSSearch) -> Vec<String> {
        search(dir, params)
            .await
            .unwrap()
            .unwrap_or_default()
            .matches
            .into_iter()
            .map(|item| item.path)
            .collect()
    }

    fn found(path: &str, line_number: usize, line: &str) -> Match {
        Match {
            path: path.to_string(),
            result: Some(MatchResult::Found {
                line_number: Some(line_number),
                line: line.to_string(),
            }),
        }
    }

    fn file_match(path: &str) -> Match {
        Match { path: path.to_string(), result: Some(MatchResult::FileMatch) }
    }

    fn count(path: &str, count: usize) -> Match {
        Match {
            path: path.to_string(),
            result: Some(MatchResult::Count { count }),
        }
    }

    #[tokio::test]
    async fn test_glob_selects_files_like_ripgrep() {
        let fixture = fixture_files(&[
            ("a.rs", b"needle"),
            ("b.ts", b"needle"),
            ("src/c.rs", b"needle"),
            ("src/deep/d.ts", b"needle"),
        ])
        .unwrap();
        let all = vec!["a.rs", "b.ts", "src/c.rs", "src/deep/d.ts"];
        let cases = [
            ("", None, all.clone()),
            ("*", None, all.clone()),
            ("*.{rs,ts}", None, all),
            ("*.rs", None, vec!["a.rs", "src/c.rs"]),
            ("**/*.rs", None, vec!["a.rs", "src/c.rs"]),
            ("src/**/*.rs", None, vec!["src/c.rs"]),
            ("src/**", None, vec!["src/c.rs", "src/deep/d.ts"]),
            ("./src/**", None, vec!["src/c.rs", "src/deep/d.ts"]),
            ("/a.rs", None, vec!["a.rs"]),
            ("!*.rs", None, vec!["b.ts", "src/deep/d.ts"]),
            ("!src", None, vec!["a.rs", "b.ts"]),
            ("!./src/**", None, vec!["a.rs", "b.ts"]),
            ("!a.rs", Some("rust"), vec!["src/c.rs"]),
            ("", Some("rust"), vec!["a.rs", "src/c.rs"]),
            ("*.ts", Some("rust"), vec!["b.ts", "src/deep/d.ts"]),
        ];

        for (glob, file_type, expected) in cases {
            let actual = search_paths(
                &fixture,
                FSSearch {
                    pattern: "needle".to_string(),
                    glob: Some(glob.to_string()),
                    file_type: file_type.map(str::to_string),
                    ..Default::default()
                },
            )
            .await;

            assert_eq!(actual, expected, "glob: {glob}, type: {file_type:?}");
        }
    }

    #[tokio::test]
    async fn test_glob_is_relative_to_the_searched_directory() {
        let fixture =
            fixture_files(&[("sub/src/a.rs", b"needle"), ("sub/b.rs", b"needle")]).unwrap();

        let actual = search_paths(
            &fixture,
            FSSearch {
                pattern: "needle".to_string(),
                path: Some("sub".to_string()),
                glob: Some("src/**".to_string()),
                ..Default::default()
            },
        )
        .await;

        let expected = vec!["sub/src/a.rs"];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_invalid_glob_is_an_error() {
        let fixture = fixture_files(&[("a.rs", b"needle")]).unwrap();

        for path in [None, Some("a.rs".to_string())] {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: "needle".to_string(),
                    path,
                    glob: Some("{a,b".to_string()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .to_string();

            let expected = "Invalid glob pattern: {a,b";
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_filters_do_not_apply_to_a_file_as_path() {
        let fixture = fixture_files(&[("a.rs", b"needle")]).unwrap();

        for (glob, file_type) in [(Some("*.ts"), None), (None, Some("py"))] {
            let actual = search_paths(
                &fixture,
                FSSearch {
                    pattern: "needle".to_string(),
                    path: Some("a.rs".to_string()),
                    glob: glob.map(str::to_string),
                    file_type: file_type.map(str::to_string),
                    ..Default::default()
                },
            )
            .await;

            let expected = vec!["a.rs"];
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_multiline_matches_across_lines() {
        // The two matches are adjacent, so the searcher reports them as one
        // block
        let fixture = fixture_files(&[("m.txt", b"zero\none\ntwo\none\ntwo\n")]).unwrap();
        let cases = [
            (OutputMode::FilesWithMatches, vec![file_match("m.txt")]),
            (OutputMode::Count, vec![count("m.txt", 2)]),
            (
                OutputMode::Content,
                vec![
                    found("m.txt", 2, "one"),
                    found("m.txt", 3, "two"),
                    found("m.txt", 4, "one"),
                    found("m.txt", 5, "two"),
                ],
            ),
        ];

        for (output_mode, matches) in cases {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: "one.two".to_string(),
                    output_mode: Some(output_mode),
                    multiline: Some(true),
                    // Models send zero for no context
                    context: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let expected = Some(SearchResult { matches, ..Default::default() });
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_multiline_counts_like_ripgrep() {
        let fixture = fixture_files(&[
            ("blank.txt", b"header\n\nfooter\n"),
            ("no_newline.txt", b"end end"),
            ("words.txt", b"foo foo\nbar\n"),
        ])
        .unwrap();
        let cases = [
            ("^$", vec![count("blank.txt", 1)]),
            (r"^\s*$", vec![count("blank.txt", 1)]),
            (r"er\s*$", vec![count("blank.txt", 2)]),
            ("end", vec![count("no_newline.txt", 1)]),
            (r"\bfoo\s+\b", vec![count("words.txt", 2)]),
        ];

        for (pattern, matches) in cases {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: pattern.to_string(),
                    output_mode: Some(OutputMode::Count),
                    multiline: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let expected = Some(SearchResult { matches, ..Default::default() });
            assert_eq!(actual, expected, "pattern: {pattern}");
        }
    }

    #[tokio::test]
    async fn test_line_anchors_match_at_every_line() {
        let fixture = fixture_files(&[("m.txt", b"one\ntwo\nthree\n")]).unwrap();

        for multiline in [None, Some(true)] {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: "^two$".to_string(),
                    output_mode: Some(OutputMode::Content),
                    multiline,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let expected = Some(SearchResult {
                matches: vec![found("m.txt", 2, "two")],
                ..Default::default()
            });
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_newline_in_pattern_without_multiline_is_an_error() {
        let fixture = fixture_files(&[("m.txt", b"one\ntwo\n")]).unwrap();

        let actual = search(
            &fixture,
            FSSearch { pattern: r"one\ntwo".to_string(), ..Default::default() },
        )
        .await
        .unwrap_err();

        let expected = concat!(
            r"Invalid regex pattern (set multiline to true to match across lines): one\ntwo: ",
            r#"the literal "\n" is not allowed in a regex"#
        );
        assert_eq!(format!("{actual:#}"), expected);
    }

    #[tokio::test]
    async fn test_line_in_another_encoding() {
        let fixture =
            fixture_files(&[("latin.txt", b"hit \xb1\xea\n"), ("ok.txt", b"hit ok\n")]).unwrap();
        let cases = [
            (
                OutputMode::FilesWithMatches,
                vec![file_match("latin.txt"), file_match("ok.txt")],
            ),
            (
                OutputMode::Count,
                vec![count("latin.txt", 1), count("ok.txt", 1)],
            ),
            (
                OutputMode::Content,
                vec![
                    found("latin.txt", 1, "hit \u{fffd}\u{fffd}"),
                    found("ok.txt", 1, "hit ok"),
                ],
            ),
        ];

        for (output_mode, matches) in cases {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: "hit".to_string(),
                    output_mode: Some(output_mode),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let expected = Some(SearchResult { matches, ..Default::default() });
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_binary_files_of_a_directory_are_skipped() {
        let late = format!("hit\n{}\0more hit\n", "a".repeat(600));
        let utf_16 = "\u{feff}hit\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let fixture = fixture_files(&[
            ("late.dat", late.as_bytes()),
            ("text_extension.txt", b"hit\0"),
            ("text.txt", b"hit\n"),
            ("utf_16.txt", &utf_16),
        ])
        .unwrap();

        for multiline in [None, Some(true)] {
            let actual = search_paths(
                &fixture,
                FSSearch { pattern: "hit".to_string(), multiline, ..Default::default() },
            )
            .await;

            let expected = vec!["text.txt", "utf_16.txt"];
            assert_eq!(actual, expected, "multiline: {multiline:?}");
        }
    }

    #[tokio::test]
    async fn test_late_zero_byte_does_not_hide_the_matches_of_a_named_file() {
        let late = format!("hit\n{}\0more hit\n", "a".repeat(600));
        let fixture =
            fixture_files(&[("late.dat", late.as_bytes()), ("binary.exe", b"hit")]).unwrap();
        let cases = [
            ("late.dat", Some(vec![count("late.dat", 2)])),
            ("binary.exe", None),
        ];

        for (path, matches) in cases {
            let actual = search(
                &fixture,
                FSSearch {
                    pattern: "hit".to_string(),
                    path: Some(path.to_string()),
                    output_mode: Some(OutputMode::Count),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let expected = matches.map(|matches| SearchResult { matches, ..Default::default() });
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_unreadable_files_are_counted() {
        let fixture = fixture_files(&[(UNREADABLE, b"hit"), ("ok.txt", b"hit")]).unwrap();
        let cases = [("hit", vec![file_match("ok.txt")]), ("absent", vec![])];

        for (pattern, matches) in cases {
            let actual = search(
                &fixture,
                FSSearch { pattern: pattern.to_string(), ..Default::default() },
            )
            .await
            .unwrap();

            let expected = Some(SearchResult { matches, unreadable_files: 1 });
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_hidden_files_are_searched_but_not_git_and_ignored_files() {
        let fixture = fixture_files(&[
            (".github/workflows/ci.yml", b"hit"),
            (".env", b"hit"),
            ("a.txt", b"hit"),
            (".git/config", b"hit"),
            ("sub/.git", b"hit"),
            (".gitignore", b"build\n.secret"),
            ("build/out.txt", b"hit"),
            (".secret", b"hit"),
        ])
        .unwrap();
        let all = vec![".env", ".github/workflows/ci.yml", "a.txt"];
        let cases = [
            (None, all.clone()),
            (Some("*"), all),
            (Some(".env"), vec![".env"]),
            (Some(".github/**"), vec![".github/workflows/ci.yml"]),
            (Some(".secret"), vec![]),
        ];

        for (glob, expected) in cases {
            let actual = search_paths(
                &fixture,
                FSSearch {
                    pattern: "hit".to_string(),
                    glob: glob.map(str::to_string),
                    ..Default::default()
                },
            )
            .await;

            assert_eq!(actual, expected, "{glob:?}");
        }
    }

    #[tokio::test]
    async fn test_named_git_and_ignored_directories_are_searched() {
        let fixture = fixture_files(&[
            (".git/config", b"hit"),
            (".gitignore", b"build/"),
            ("build/out.txt", b"hit"),
        ])
        .unwrap();

        for (path, expected) in [(".git", ".git/config"), ("build", "build/out.txt")] {
            let actual = search_paths(
                &fixture,
                FSSearch {
                    pattern: "hit".to_string(),
                    path: Some(path.to_string()),
                    ..Default::default()
                },
            )
            .await;

            assert_eq!(actual, vec![expected]);
        }
    }

    #[tokio::test]
    async fn test_unreadable_files_outside_the_glob_are_not_counted() {
        let fixture = fixture_files(&[(UNREADABLE, b"hit"), ("ok.rs", b"hit")]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "hit".to_string(),
                glob: Some("*.rs".to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let expected =
            Some(SearchResult { matches: vec![file_match("ok.rs")], ..Default::default() });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_unreadable_file_as_path_is_an_error() {
        let fixture = fixture_files(&[(UNREADABLE, b"hit")]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "hit".to_string(),
                path: Some(UNREADABLE.to_string()),
                ..Default::default()
            },
        )
        .await;

        assert!(actual.is_err());
    }

    #[tokio::test]
    async fn test_matches_are_sorted_by_path() {
        let fixture =
            fixture_files(&[("b.txt", b"hit"), ("a.txt", b"hit"), ("a/c.txt", b"hit")]).unwrap();

        let actual = search_paths(
            &fixture,
            FSSearch { pattern: "hit".to_string(), ..Default::default() },
        )
        .await;

        let expected = vec!["a/c.txt", "a.txt", "b.txt"];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_context_belongs_to_its_match() {
        let fixture = fixture_files(&[("a.txt", b"b1\nHIT1\na1\nx\nb2\nHIT2\na2\n")]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "HIT".to_string(),
                output_mode: Some(OutputMode::Content),
                context: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let context_match = |line_number, before: &str, line: &str, after: &str| Match {
            path: "a.txt".to_string(),
            result: Some(MatchResult::ContextMatch {
                line_number: Some(line_number),
                line: line.to_string(),
                before_context: vec![before.to_string()],
                after_context: vec![after.to_string()],
            }),
        };
        let expected = Some(SearchResult {
            matches: vec![
                context_match(2, "b1", "HIT1", "a1"),
                context_match(6, "b2", "HIT2", "a2"),
            ],
            ..Default::default()
        });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_long_lines_are_shortened_around_the_match() {
        let long = |before: usize, after: usize| {
            format!("{}hit{}\n", "ż".repeat(before), "b".repeat(after))
        };
        let content = [long(0, 497), long(0, 600), long(1000, 1000), long(600, 0)].concat();
        let fixture = fixture_files(&[("min.js", content.as_bytes())]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "hit".to_string(),
                output_mode: Some(OutputMode::Content),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let lines = [
            format!("hit{}", "b".repeat(497)),
            format!("hit{}...[103 chars truncated]", "b".repeat(497)),
            format!(
                "[875 chars truncated]...{}hit{}...[628 chars truncated]",
                "ż".repeat(125),
                "b".repeat(372)
            ),
            format!("[103 chars truncated]...{}hit", "ż".repeat(497)),
        ];
        let matches = (1..)
            .zip(&lines)
            .map(|(number, line)| found("min.js", number, line))
            .collect();
        let expected = Some(SearchResult { matches, ..Default::default() });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_long_line_shows_a_match_that_needs_the_space_at_its_end() {
        let content = format!("{}hit \n", "b".repeat(600));
        let fixture = fixture_files(&[("a.txt", content.as_bytes())]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "hit +$".to_string(),
                output_mode: Some(OutputMode::Content),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let line = format!("[103 chars truncated]...{}hit", "b".repeat(497));
        let expected = Some(SearchResult {
            matches: vec![found("a.txt", 1, &line)],
            ..Default::default()
        });
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_long_context_lines_are_shortened() {
        let long = "b".repeat(501);
        let content = format!("{long}\nhit\n{long}\n");
        let fixture = fixture_files(&[("a.txt", content.as_bytes())]).unwrap();

        let actual = search(
            &fixture,
            FSSearch {
                pattern: "hit".to_string(),
                output_mode: Some(OutputMode::Content),
                context: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let shortened = format!("{}...[1 chars truncated]", "b".repeat(500));
        let expected = Some(SearchResult {
            matches: vec![Match {
                path: "a.txt".to_string(),
                result: Some(MatchResult::ContextMatch {
                    line_number: Some(2),
                    line: "hit".to_string(),
                    before_context: vec![shortened.clone()],
                    after_context: vec![shortened],
                }),
            }],
            ..Default::default()
        });
        assert_eq!(actual, expected);
    }
}
