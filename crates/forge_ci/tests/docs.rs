use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use pretty_assertions::assert_eq;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Lists the README and every page in `docs/`, relative to the repository.
fn pages() -> Vec<PathBuf> {
    let mut pages: Vec<PathBuf> = fs::read_dir(root().join("docs"))
        .unwrap()
        .map(|entry| Path::new("docs").join(entry.unwrap().file_name()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    pages.push(PathBuf::from("README.md"));
    pages.sort();
    pages
}

/// Lists the decision records and the contributing guide that links to them.
fn project_pages() -> Vec<PathBuf> {
    let mut pages: Vec<PathBuf> = fs::read_dir(root().join("docs/decisions"))
        .unwrap()
        .map(|entry| Path::new("docs/decisions").join(entry.unwrap().file_name()))
        .collect();
    pages.push(PathBuf::from("CONTRIBUTING.md"));
    pages.sort();
    pages
}

/// Returns the lines of a page outside fenced code blocks.
fn prose(markdown: &str) -> Vec<&str> {
    let mut fenced = false;
    markdown
        .lines()
        .filter(|line| {
            let fence = line.trim_start().starts_with("```");
            fenced ^= fence;
            !fenced && !fence
        })
        .collect()
}

/// Returns the anchors that GitHub creates for the headings of a page.
fn anchors(markdown: &str) -> HashSet<String> {
    let mut seen = HashMap::<String, usize>::new();
    prose(markdown)
        .into_iter()
        .filter(|line| line.trim_start_matches('#').starts_with(' ') && line.starts_with('#'))
        .map(|line| {
            let slug: String = line
                .trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let count = seen.entry(slug.clone()).or_default();
            *count += 1;
            match *count {
                1 => slug,
                n => format!("{slug}-{}", n - 1),
            }
        })
        .collect()
}

/// Returns the targets of the inline links in a page, without code spans.
fn links(markdown: &str) -> Vec<String> {
    prose(markdown)
        .into_iter()
        .flat_map(|line| {
            let text: String = line.split('`').step_by(2).collect();
            text.split("](")
                .skip(1)
                .filter_map(|rest| rest.split(')').next().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .filter(|link| !link.contains("://") && !link.starts_with("mailto:"))
        .collect()
}

/// Resolves `..` in a relative path without reading the file system.
fn normalize(path: &Path) -> PathBuf {
    path.components()
        .fold(PathBuf::new(), |mut path, component| {
            match component {
                Component::ParentDir => {
                    path.pop();
                }
                Component::CurDir => {}
                other => path.push(other),
            }
            path
        })
}

#[test]
fn test_relative_links_and_anchors_resolve() {
    let mut fixture = pages();
    fixture.extend(project_pages());

    let actual: Vec<String> = fixture
        .iter()
        .flat_map(|page| {
            let markdown = fs::read_to_string(root().join(page)).unwrap();
            links(&markdown)
                .into_iter()
                .filter(|link| {
                    let (file, anchor) = link.split_once('#').unwrap_or((link, ""));
                    let target = match file {
                        "" => page.clone(),
                        file => normalize(&page.parent().unwrap().join(file)),
                    };
                    let target = root().join(target);
                    let found = target.exists()
                        && (anchor.is_empty()
                            || anchors(&fs::read_to_string(target).unwrap()).contains(anchor));
                    !found
                })
                .map(|link| format!("{}: {link}", page.display()))
                .collect::<Vec<_>>()
        })
        .collect();

    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_every_page_has_one_title() {
    let mut fixture = pages();
    fixture.extend(project_pages());

    let actual: Vec<PathBuf> = fixture
        .into_iter()
        .filter(|page| page.starts_with("docs"))
        .filter(|page| {
            let markdown = fs::read_to_string(root().join(page)).unwrap();
            let titles = prose(&markdown)
                .into_iter()
                .filter(|line| line.starts_with("# "))
                .count();
            !markdown.starts_with("# ") || titles != 1
        })
        .collect();

    let expected: Vec<PathBuf> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_index_links_to_every_page() {
    let fixture = fs::read_to_string(root().join("docs/README.md")).unwrap();

    let linked: HashSet<String> = links(&fixture)
        .into_iter()
        .map(|link| link.split('#').next().unwrap().to_string())
        .collect();
    let actual: Vec<PathBuf> = pages()
        .into_iter()
        .filter(|page| page.starts_with("docs") && !page.ends_with("README.md"))
        .filter(|page| !linked.contains(page.file_name().unwrap().to_str().unwrap()))
        .collect();

    let expected: Vec<PathBuf> = vec![];
    assert_eq!(actual, expected);
}

/// Returns what is wrong with the name, title, date, status, source or sections
/// of a decision record. Only the first 50 records have a number, because
/// branches took the same next number again and again.
fn decision_faults(name: &str, record: &str) -> Vec<String> {
    let (number, rest) = match name.split_once('-') {
        Some((number, rest)) if number.starts_with('0') => (Some(number), rest),
        _ => (None, name),
    };
    let date = rest.splitn(4, '-').take(3).collect::<Vec<_>>().join("-");
    let field = |label: &str| {
        record
            .lines()
            .find_map(|line| line.strip_prefix(&format!("- **{label}:** ")))
            .unwrap_or_default()
    };
    let is_date = date.len() == 10
        && date.split('-').map(str::len).eq([4, 2, 2])
        && date.chars().all(|c| c.is_ascii_digit() || c == '-');
    let source = "https://github.com/aigentist/wissetty/";
    let sections: Vec<&str> = record
        .split("\n## ")
        .skip(1)
        .filter_map(|section| section.split_once('\n'))
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(title, _)| title.trim())
        .collect();
    let has_sections = sections.starts_with(&["Decision", "Reasons", "Rejected"]);
    let status = field("Status");

    [
        (
            number.is_none_or(|number| number <= "0050"),
            "new records have no number",
        ),
        (is_date, "file name has no date"),
        (
            number.is_none_or(|number| record.starts_with(&format!("# {number}: "))),
            "title has another number",
        ),
        (field("Date") == date, "date differs from the file name"),
        (
            status == "in force" || status.starts_with("replaced by "),
            "status is missing or unknown",
        ),
        (
            field("Source").contains(source),
            "source has no pull request or issue",
        ),
        (
            has_sections,
            "sections Decision, Reasons and Rejected are missing, empty or in another order",
        ),
    ]
    .into_iter()
    .filter(|(ok, _)| !ok)
    .map(|(_, fault)| format!("{name}: {fault}"))
    .collect()
}

#[test]
fn test_decisions_have_a_date_a_status_and_a_source() {
    let fixture = project_pages();

    let actual: Vec<String> = fixture
        .into_iter()
        .filter(|page| page.starts_with("docs") && !page.ends_with("README.md"))
        .flat_map(|page| {
            let record = fs::read_to_string(root().join(&page)).unwrap();
            let name = page.file_name().unwrap().to_str().unwrap();
            decision_faults(name, &record)
        })
        .collect();

    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_new_decision_needs_no_number() {
    let fixture = "# Topic\n\n- **Date:** 2027-01-01\n- **Status:** in force\n- **Source:** https://github.com/aigentist/wissetty/pull/1\n\n## Decision\n\nA.\n\n## Reasons\n\nB.\n\n## Rejected\n\nC.\n";

    let actual = decision_faults("2027-01-01-topic.md", fixture);

    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}

#[test]
fn test_decision_faults_are_found() {
    let fixture = "# Topic\n\nDecided in December 2026.\n";

    let actual = decision_faults("0051-topic.md", fixture);

    let expected = [
        "new records have no number",
        "file name has no date",
        "title has another number",
        "date differs from the file name",
        "status is missing or unknown",
        "source has no pull request or issue",
        "sections Decision, Reasons and Rejected are missing, empty or in another order",
    ]
    .map(|fault| format!("0051-topic.md: {fault}"))
    .to_vec();
    assert_eq!(actual, expected);
}

#[test]
fn test_provider_tables_match_the_built_in_providers() {
    let fixture = fs::read_to_string(root().join("docs/providers.md")).unwrap();
    let config =
        fs::read_to_string(root().join("crates/forge_repo/src/provider/provider.json")).unwrap();
    let config: Vec<serde_json::Value> = serde_json::from_str(&config).unwrap();

    let mut actual: Vec<&str> = prose(&fixture)
        .into_iter()
        .skip_while(|line| *line != "## Supported providers")
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter(|line| line.starts_with('|'))
        .filter_map(|line| line.split('`').nth(1))
        .collect();
    actual.sort();

    // The generic endpoints are described in their own section.
    let mut expected: Vec<&str> = config
        .iter()
        .map(|provider| provider["id"].as_str().unwrap())
        .filter(|id| !id.ends_with("_compatible"))
        .collect();
    expected.sort();
    assert_eq!(actual, expected);
}

/// Returns the points of release notes that link to no pull request or commit.
/// Sections that do not describe changes are left out, so a new section is
/// checked until it is added here.
fn points_without_link(notes: &str) -> Vec<&str> {
    let other = [
        "Install",
        "Install or update",
        "Supported systems",
        "What it does",
        "Coming from ForgeCode",
        "Known limits",
        "Thank you",
    ];
    let source = "](https://github.com/aigentist/wissetty/";
    let mut section = "";
    prose(notes)
        .into_iter()
        .filter(|line| {
            section = line.strip_prefix("## ").unwrap_or(section);
            line.trim_start().starts_with("- ")
                && !other.contains(&section.trim())
                && !line.contains(&format!("{source}pull/"))
                && !line.contains(&format!("{source}commit/"))
        })
        .collect()
}

#[test]
fn test_points_without_link_are_found() {
    let fixture = "## What is new\n\n\
        - One ([#1](https://github.com/aigentist/wissetty/pull/1)).\n\
        - Two ([abc](https://github.com/aigentist/wissetty/commit/abc)).\n\
        - Three.\n\n\
        ## Known limits\n\n- Four.\n\n## A new section\n\n- Five (#5).\n";

    let actual = points_without_link(fixture);

    let expected = vec!["- Three.", "- Five (#5)."];
    assert_eq!(actual, expected);
}

#[test]
fn test_release_notes_link_to_pull_requests() {
    let fixture = fs::read_dir(root().join("docs/releases")).unwrap();

    let actual: Vec<String> = fixture
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            let notes = fs::read_to_string(&path).unwrap();
            let name = path.file_name().unwrap().display().to_string();
            points_without_link(&notes)
                .into_iter()
                .map(|point| format!("{name}: {point}"))
                .collect::<Vec<_>>()
        })
        .collect();

    let expected: Vec<String> = vec![];
    assert_eq!(actual, expected);
}
