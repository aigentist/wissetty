use std::cmp::Reverse;

use forge_app::utils::escape_control;
use forge_domain::{Permission, Policy, PolicyConfig, Rule};
use forge_select::SelectRow;
use serde::Serialize;

use crate::info::Info;

/// Shown to scripts for a value that a rule does not have
const NO_VALUE: &str = "-";

/// The parts of a rule as the file names them.
struct RuleParts<'a> {
    key: &'static str,
    pattern: &'a str,
    dir: Option<&'a str>,
}

impl<'a> RuleParts<'a> {
    fn new(rule: &'a Rule) -> Self {
        let (key, pattern, dir) = match rule {
            Rule::Write(rule) => ("write", &rule.write, &rule.dir),
            Rule::Read(rule) => ("read", &rule.read, &rule.dir),
            Rule::Execute(rule) => ("command", &rule.command, &rule.dir),
            Rule::Fetch(rule) => ("url", &rule.url, &rule.dir),
            Rule::Mcp(rule) => ("mcp", &rule.mcp, &rule.dir),
        };
        Self { key, pattern, dir: dir.as_deref() }
    }

    /// Describes the pattern and the directory on one line.
    fn text(&self) -> String {
        let pattern = escape_control(self.pattern);
        match self.dir {
            Some(dir) => format!("{pattern} (in {})", escape_control(dir)),
            None => pattern,
        }
    }
}

/// Writes a value as JSON on one line that cannot control the terminal. JSON
/// itself allows the control characters from U+007F to U+009F.
fn to_json(value: &impl Serialize) -> anyhow::Result<String> {
    let mut line = String::new();
    for character in serde_json::to_string(value)?.chars() {
        if character.is_control() {
            line.push_str(&format!("\\u{:04x}", u32::from(character)));
        } else {
            line.push(character);
        }
    }
    Ok(line)
}

/// Returns the key of a group of rules, or None for a single rule.
fn group_key(policy: &Policy) -> Option<&'static str> {
    match policy {
        Policy::Simple { .. } => None,
        Policy::All { .. } => Some("all"),
        Policy::Any { .. } => Some("any"),
        Policy::Not { .. } => Some("not"),
    }
}

/// Returns the rules with their position in the file's set, the strictest
/// permission first and the groups at the end.
fn sorted(rules: &PolicyConfig) -> Vec<(usize, &Policy)> {
    let mut sorted: Vec<_> = rules.policies.iter().enumerate().collect();
    sorted.sort_by_key(|(_, policy)| {
        Reverse(
            policy
                .permission()
                .map(|permission| permission.restrictiveness() + 1),
        )
    });
    sorted
}

/// Describes a rule exactly, with all nested rules of a group, as JSON on one
/// line.
///
/// # Arguments
///
/// * `policy` - The rule
///
/// # Errors
///
/// Returns an error if the rule cannot be serialized.
pub fn rule_json(policy: &Policy) -> anyhow::Result<String> {
    to_json(policy)
}

/// Lists the rules under a title for each permission.
///
/// # Arguments
///
/// * `rules` - The rules to list
///
/// # Errors
///
/// Returns an error if a rule cannot be serialized.
pub fn rules_info(rules: &PolicyConfig) -> anyhow::Result<Info> {
    let mut info = Info::new();
    let mut last: Option<Option<&Permission>> = None;
    for (_, policy) in sorted(rules) {
        let permission = policy.permission();
        if last != Some(permission) {
            info = info.add_title(
                permission
                    .map_or_else(|| "GROUPS".to_string(), |permission| permission.to_string()),
            );
            last = Some(permission);
        }
        info = match policy {
            Policy::Simple { rule, .. } => {
                let parts = RuleParts::new(rule);
                info.add_key_value(parts.key, parts.text())
            }
            group => info.add_value(rule_json(group)?),
        };
    }
    Ok(info)
}

/// Creates a table with one row for every rule, for scripts. The directory and
/// the pattern are JSON strings, so that spaces and quotes in them are exact.
///
/// # Arguments
///
/// * `rules` - The rules to list
///
/// # Errors
///
/// Returns an error if a rule cannot be serialized.
pub fn rules_table(rules: &PolicyConfig) -> anyhow::Result<Info> {
    let mut info = Info::new();
    for (index, policy) in sorted(rules) {
        let (permission, key, dir, pattern) = match policy {
            Policy::Simple { permission, rule } => {
                let parts = RuleParts::new(rule);
                let dir = parts.dir.map(|dir| to_json(&dir)).transpose()?;
                (
                    permission.to_string().to_lowercase(),
                    parts.key,
                    dir.unwrap_or_else(|| NO_VALUE.to_string()),
                    to_json(&parts.pattern)?,
                )
            }
            group => (
                NO_VALUE.to_string(),
                group_key(group).unwrap_or(NO_VALUE),
                NO_VALUE.to_string(),
                rule_json(group)?,
            ),
        };
        info = info
            .add_title(index)
            .add_key_value("permission", permission)
            .add_key_value("type", key)
            .add_key_value("directory", dir)
            .add_key_value("pattern", pattern);
    }
    Ok(info)
}

/// Returns one row for each rule. The raw value of a row is the position of the
/// rule in the set of `rules`.
///
/// # Arguments
///
/// * `rules` - The rules to choose from
///
/// # Errors
///
/// Returns an error if a rule cannot be serialized.
pub fn rule_rows(rules: &PolicyConfig) -> anyhow::Result<Vec<SelectRow>> {
    sorted(rules)
        .into_iter()
        .map(|(index, policy)| {
            let (permission, key, text) = match policy {
                Policy::Simple { permission, rule } => {
                    let parts = RuleParts::new(rule);
                    (permission.to_string(), parts.key, parts.text())
                }
                group => (
                    "GROUP".to_string(),
                    group_key(group).unwrap_or(NO_VALUE),
                    rule_json(group)?,
                ),
            };
            let display = format!("{permission:<7}  {key:<7}  {text}");
            Ok(SelectRow::new(index.to_string(), display.clone()).search(display))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::porcelain::Porcelain;

    /// Rules of every kind, with characters that need care.
    fn fixture() -> PolicyConfig {
        serde_json::from_value(json!({ "policies": [
            { "permission": "allow", "rule": { "read": "**/*" } },
            { "permission": "allow", "rule": { "command": "git status ", "dir": "/home/me/my project " } },
            { "permission": "allow", "rule": { "command": "printf 'a\nb' \u{1b}[2J\u{9b}2J" } },
            { "permission": "confirm", "rule": { "url": "https://example.com/*" } },
            { "permission": "confirm", "rule": { "mcp": "mcp_tracker_*" } },
            { "permission": "deny", "rule": { "write": "**/.env" } },
            { "all": [
                { "permission": "allow", "rule": { "write": "src/**" } },
                { "not": { "permission": "allow", "rule": { "write": "src/main.rs" } } }
            ] }
        ] }))
        .unwrap()
    }

    #[test]
    fn test_info_groups_the_rules_with_the_strictest_first() {
        let fixture = fixture();
        let actual = strip_ansi_escapes::strip_str(rules_info(&fixture).unwrap().to_string());
        assert_snapshot!(actual);
    }

    #[test]
    fn test_table_shows_exact_values() {
        let fixture = fixture();
        let actual = Porcelain::from(&rules_table(&fixture).unwrap())
            .drop_col(0)
            .uppercase_headers()
            .to_string();
        assert_snapshot!(actual);
    }

    #[test]
    fn test_rows_lead_back_to_their_rules() {
        let fixture = fixture();

        let actual: Vec<_> = rule_rows(&fixture)
            .unwrap()
            .into_iter()
            .map(|row| fixture.policies.iter().nth(row.raw.parse().unwrap()))
            .collect();

        let expected: Vec<_> = sorted(&fixture)
            .into_iter()
            .map(|(_, policy)| Some(policy))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_rows_show_the_rules() {
        let actual = rule_rows(&fixture())
            .unwrap()
            .into_iter()
            .map(|row| row.display)
            .collect::<Vec<_>>()
            .join("\n");
        assert_snapshot!(actual);
    }
}
