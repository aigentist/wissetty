use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use console::style;
use forge_domain::FSSearch;
use regex::{Regex, RegexBuilder};

use crate::utils::{escape_control, format_display_path};
use crate::{Match, MatchResult, SearchResult};

const MAX_HITS: usize = 6;
/// Longest part of a line that is shown.
const MAX_LINE_CHARS: usize = 120;

/// Describes the result of a search for the user: how much was found and the
/// first hits with the marked matches.
///
/// # Arguments
///
/// * `input` - The parameters of the search
/// * `result` - What was found, or nothing
/// * `cwd` - Directory to which the paths are relative
pub(crate) fn format_search(input: &FSSearch, result: Option<&SearchResult>, cwd: &Path) -> String {
    let matches = result.map_or(&[][..], |result| &result.matches);
    let pattern = pattern(input);
    let mut rows = vec![summary(matches)];
    rows.extend(
        matches
            .iter()
            .take(MAX_HITS)
            .map(|hit| format_hit(hit, pattern.as_ref(), cwd)),
    );
    let hidden = matches.len().saturating_sub(MAX_HITS);
    if hidden > 0 {
        let row = format!("… +{}", count_of(hidden, "line", "lines"));
        rows.push(style(row).dim().to_string());
    }
    rows.join("\n")
}

fn pattern(input: &FSSearch) -> Option<Regex> {
    let is_multiline = input.multiline.unwrap_or(false);
    RegexBuilder::new(&input.pattern)
        .case_insensitive(input.case_insensitive.unwrap_or(false))
        .multi_line(is_multiline)
        .dot_matches_new_line(is_multiline)
        .build()
        .ok()
}

fn count_of(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn summary(matches: &[Match]) -> String {
    let mut files = HashSet::new();
    let mut lines = 0;
    for hit in matches {
        lines += match &hit.result {
            Some(MatchResult::Found { .. } | MatchResult::ContextMatch { .. }) => 1,
            Some(MatchResult::Count { count }) => *count,
            Some(MatchResult::FileMatch) | None => 0,
            Some(MatchResult::Error(_)) => continue,
        };
        files.insert(&hit.path);
    }
    let files = match files.len() {
        0 => return "no matches".to_string(),
        count => count_of(count, "file", "files"),
    };
    match lines {
        // Only the files are known
        0 => files,
        count => format!("{} in {files}", count_of(count, "match", "matches")),
    }
}

fn format_hit(hit: &Match, pattern: Option<&Regex>, cwd: &Path) -> String {
    let path = escape_control(&format_display_path(Path::new(&hit.path), cwd));
    let path = style(path).cyan();
    match &hit.result {
        Some(
            MatchResult::Found { line_number, line }
            | MatchResult::ContextMatch { line_number, line, .. },
        ) => {
            let number = line_number
                .map(|number| style(format!(":{number}")).dim().to_string())
                .unwrap_or_default();
            let line: String = excerpt(line, pattern)
                .into_iter()
                .map(|(text, is_match)| match is_match {
                    true => style(text).yellow().bold().to_string(),
                    false => text,
                })
                .collect();
            format!("{path}{number}  {line}")
        }
        Some(MatchResult::Count { count }) => format!("{path}  {count}"),
        Some(MatchResult::Error(error)) => format!("{path}  {}", escape_control(error)),
        Some(MatchResult::FileMatch) | None => path.to_string(),
    }
}

/// Returns the row with the first match, cut around it, in pieces that are a
/// match or not.
fn excerpt(line: &str, pattern: Option<&Regex>) -> Vec<(String, bool)> {
    let found: Vec<Range<usize>> = pattern
        .map(|pattern| pattern.find_iter(line).map(|found| found.range()).collect())
        .unwrap_or_default();
    let first = found.first().map_or(0, |range| range.start);
    let before = line.get(..first).unwrap_or_default();
    let row_start = before.rfind('\n').map_or(0, |index| index + 1);
    let row: Vec<(usize, char)> = line
        .char_indices()
        .skip_while(|(index, c)| *index < row_start || c.is_whitespace())
        .take_while(|(_, c)| *c != '\n')
        .collect();

    let skipped = if row.len() > MAX_LINE_CHARS {
        let position = row.iter().take_while(|(index, _)| *index < first).count();
        position
            .saturating_sub(MAX_LINE_CHARS / 4)
            .min(row.len() - MAX_LINE_CHARS)
    } else {
        0
    };
    let mut pieces: Vec<(String, bool)> = Vec::new();
    if skipped > 0 {
        pieces.push(("…".to_string(), false));
    }
    for (index, c) in row.iter().skip(skipped).take(MAX_LINE_CHARS) {
        let is_match = found.iter().any(|range| range.contains(index));
        if pieces.last().is_none_or(|(_, last)| *last != is_match) {
            pieces.push((String::new(), is_match));
        }
        if let Some((text, _)) = pieces.last_mut() {
            match c {
                '\t' => text.push(' '),
                c => text.push_str(&escape_control(c.encode_utf8(&mut [0; 4]))),
            }
        }
    }
    if row.len() > skipped + MAX_LINE_CHARS {
        pieces.push(("…".to_string(), false));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn found(path: &str, number: usize, line: &str) -> Match {
        let line = line.to_string();
        let result = MatchResult::Found { line_number: Some(number), line };
        Match { path: format!("/project/{path}"), result: Some(result) }
    }

    fn file(path: &str, result: MatchResult) -> Match {
        Match { path: format!("/project/{path}"), result: Some(result) }
    }

    fn search(pattern: &str) -> FSSearch {
        FSSearch { pattern: pattern.to_string(), ..Default::default() }
    }

    fn shown(matches: Vec<Match>) -> String {
        let result = SearchResult { matches, ..Default::default() };
        let text = format_search(&search("foo"), Some(&result), Path::new("/project"));
        console::strip_ansi_codes(&text).into_owned()
    }

    fn marked(input: &FSSearch, line: &str) -> String {
        excerpt(line, pattern(input).as_ref())
            .into_iter()
            .map(|(text, is_match)| if is_match { format!("[{text}]") } else { text })
            .collect()
    }

    #[test]
    fn test_first_hits_are_shown() {
        let fixture = (1..=8)
            .map(|number| found(&format!("{}.rs", number % 2), number, "\tfoo();"))
            .collect();

        let actual = shown(fixture);

        let expected = "8 matches in 2 files\n1.rs:1  foo();\n0.rs:2  foo();\n1.rs:3  foo();\n0.rs:4  foo();\n1.rs:5  foo();\n0.rs:6  foo();\n… +2 lines";
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_other_results() {
        let context = MatchResult::ContextMatch {
            line_number: None,
            line: "foo".to_string(),
            before_context: vec!["before".to_string()],
            after_context: vec!["after".to_string()],
        };
        let fixture = [
            vec![file("a.rs", context)],
            vec![
                file("a.rs", MatchResult::Count { count: 3 }),
                file("b.rs", MatchResult::Count { count: 1 }),
            ],
            vec![file("a.rs", MatchResult::FileMatch)],
            vec![file("a.rs", MatchResult::Error("denied".to_string()))],
            vec![],
        ];

        let actual = fixture.map(shown);

        let expected = [
            "1 match in 1 file\na.rs  foo",
            "4 matches in 2 files\na.rs  3\nb.rs  1",
            "1 file\na.rs",
            "no matches\na.rs  denied",
            "no matches",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_matches_are_marked() {
        let ignore_case = FSSearch { case_insensitive: Some(true), ..search("foo") };
        let multiline = FSSearch { multiline: Some(true), ..search("b.*c") };
        let fixture = [
            (search("foo"), "  foo Foo foo"),
            (ignore_case, "foo Foo"),
            (multiline, "a\n  xb\nc"),
            (search("("), "a (b)"),
            (search("x*"), "abc"),
            (search("b"), "a\x1b[31mb"),
        ];

        let actual = fixture.map(|(input, line)| marked(&input, line));

        let expected = [
            "[foo] Foo [foo]",
            "[foo] [Foo]",
            "x[b]",
            "a (b)",
            "abc",
            "a\\u{1b}[31m[b]",
        ]
        .map(str::to_string);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_long_line_is_cut_around_the_match() {
        let fixture = format!("{}foo{}", "ż".repeat(200), "b".repeat(200));

        let actual = marked(&search("foo"), &fixture);

        let expected = format!("…{}[foo]{}…", "ż".repeat(30), "b".repeat(87));
        assert_eq!(actual, expected);
    }
}
