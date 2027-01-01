use anyhow::{Context, Result};
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};

use super::spec::JsonSpec;

const ENABLE_VARIABLE: &str = "WISSETTY_ACP";

/// Result of adding Wissetty to the text of a configuration file.
#[derive(Debug, PartialEq)]
pub struct Edit {
    /// The new text of the file.
    pub content: String,
    /// Whether the file already had an entry for Wissetty.
    pub existed: bool,
}

/// Adds Wissetty to the text of a configuration file and keeps everything else,
/// also comments. An existing entry keeps its own values and gets only what is
/// missing.
///
/// # Arguments
///
/// * `content` - The text of the file, empty for a new one
/// * `spec` - Place and form of the entry
/// * `command` - Path of the program
///
/// # Errors
///
/// Returns an error if the text is not valid or has another value where an
/// object is expected.
pub fn add_agent(content: &str, spec: &JsonSpec, command: &str) -> Result<Edit> {
    let root = CstRootNode::parse(content, &ParseOptions::default())?;
    let mut parent = root
        .object_value_or_create()
        .context("The file does not contain an object")?;
    for key in spec.parents {
        parent = child_object(&parent, key)?;
    }

    let existed = parent.get(spec.key).is_some();
    let entry = child_object(&parent, spec.key)?;
    for (key, value) in spec.extra {
        add_missing(&entry, key, text(value));
    }
    // An own command can be a script that takes no arguments
    if entry.get("command").is_none() {
        entry.append("command", text(command));
        add_missing(&entry, "args", CstInputValue::Array(vec![text("acp")]));
    }

    let env = child_object(&entry, "env")?;
    match env.get(ENABLE_VARIABLE) {
        Some(variable) => {
            let value = variable.value().and_then(|value| value.to_serde_value());
            if value != Some("true".into()) {
                variable.set_value(text("true"));
            }
        }
        None => {
            env.append(ENABLE_VARIABLE, text("true"));
        }
    }

    let mut content = root.to_string();
    if !content.ends_with('\n') {
        content.push('\n');
    }
    Ok(Edit { content, existed })
}

fn text(value: &str) -> CstInputValue {
    CstInputValue::String(value.to_string())
}

fn add_missing(object: &CstObject, key: &str, value: CstInputValue) {
    if object.get(key).is_none() {
        object.append(key, value);
    }
}

fn child_object(parent: &CstObject, key: &str) -> Result<CstObject> {
    parent
        .object_value_or_create(key)
        .with_context(|| format!("The value of \"{key}\" is not an object"))
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::*;
    use crate::acp_setup::spec::{Editor, SetupMethod};

    const COMMAND: &str = "/usr/bin/wissetty";

    /// All editors whose file the setup edits
    fn json_specs_fixture() -> Vec<&'static JsonSpec> {
        Editor::value_variants()
            .iter()
            .filter_map(|editor| match &editor.spec().method {
                SetupMethod::Json(spec) => Some(spec),
                SetupMethod::Snippet(_) => None,
            })
            .collect()
    }

    /// Puts members into the object that contains the agents
    fn file_fixture(spec: &JsonSpec, members: &str) -> String {
        let object = spec
            .parents
            .iter()
            .rev()
            .fold(format!("{{\n{members}\n}}"), |inner, key| {
                format!("{{ \"{key}\": {inner} }}")
            });
        format!("// My settings\n{object}\n")
    }

    /// Reads the object that contains the agents
    fn agents(spec: &JsonSpec, content: &str) -> Value {
        let root = CstRootNode::parse(content, &ParseOptions::default()).unwrap();
        spec.parents
            .iter()
            .fold(root.to_serde_value().unwrap(), |value, key| {
                value[*key].clone()
            })
    }

    #[test]
    fn test_comments_and_other_agents_are_kept() {
        for spec in json_specs_fixture() {
            let fixture = file_fixture(
                spec,
                "  // Mine\n  \"other\": { \"command\": \"other\" }, // stays",
            );

            let edit = add_agent(&fixture, spec, COMMAND).unwrap();

            let actual = (
                edit.existed,
                edit.content.contains("// My settings"),
                edit.content
                    .contains("  // Mine\n  \"other\": { \"command\": \"other\" }, // stays"),
                agents(spec, &edit.content)[spec.key]["command"].clone(),
            );
            let expected = (false, true, true, json!(COMMAND));
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn test_own_values_of_an_entry_are_kept() {
        for spec in json_specs_fixture() {
            let fixture = file_fixture(
                spec,
                &format!(
                    r#""{}": {{ "command": "/srv/start", "env": {{ "A": "1", "WISSETTY_ACP": "false" }} }}"#,
                    spec.key
                ),
            );

            let edit = add_agent(&fixture, spec, COMMAND).unwrap();

            let entry = agents(spec, &edit.content)[spec.key].clone();
            let actual = (
                edit.existed,
                entry["command"].clone(),
                entry.get("args").cloned(),
                entry["env"].clone(),
            );
            let expected = (
                true,
                json!("/srv/start"),
                None,
                json!({ "A": "1", "WISSETTY_ACP": "true" }),
            );
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn test_second_run_changes_nothing() {
        for spec in json_specs_fixture() {
            let fixture = add_agent("", spec, COMMAND).unwrap().content;

            let actual = add_agent(&fixture, spec, "/other/wissetty").unwrap();

            let expected = Edit { content: fixture, existed: true };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn test_unexpected_content_is_an_error() {
        for spec in json_specs_fixture() {
            let broken = add_agent("{ \"a\": ", spec, COMMAND).is_err();
            let array = add_agent("[]", spec, COMMAND).is_err();
            let entry = file_fixture(spec, &format!("\"{}\": 1", spec.key));
            let number = add_agent(&entry, spec, COMMAND).is_err();

            let actual = (broken, array, number);
            let expected = (true, true, true);
            assert_eq!(actual, expected);
        }
    }
}
