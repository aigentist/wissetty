//! Runs the real binary in restricted mode with paths that go through a
//! symbolic link and `..`, to check which files the tools use.
#![cfg(unix)]

mod scripted_provider;

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::{Value, json};

/// Files of the directories `work` and `other`, and the results of the calls
struct Run {
    work: BTreeMap<String, String>,
    other: BTreeMap<String, String>,
    results: Vec<String>,
}

/// Returns the names and contents of the files in a directory
fn files(dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let name = entry.file_name().display().to_string();
            files.insert(name, std::fs::read_to_string(entry.path())?);
        }
    }
    Ok(files)
}

/// Where a binary built for coverage writes its data. Without it the binary
/// leaves files in its working directory, which the tests compare.
fn coverage_file() -> Option<(&'static str, std::ffi::OsString)> {
    let name = "LLVM_PROFILE_FILE";
    std::env::var_os(name).map(|file| (name, file))
}

/// Runs the calls one after another in `work`, where `work/link` leads to
/// `other/deep`. The rules allow everything in `work` and nothing in `other`.
fn run(calls: Vec<(&'static str, Value)>) -> anyhow::Result<Run> {
    let provider = Provider::start()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let (data, work, other) = (root.join("data"), root.join("work"), root.join("other"));
    std::fs::create_dir(&data)?;
    std::fs::create_dir(&work)?;
    std::fs::create_dir_all(other.join("deep"))?;
    symlink(other.join("deep"), work.join("link"))?;
    for name in ["note.txt", "old.txt"] {
        std::fs::write(work.join(name), "text of work\n")?;
        std::fs::write(other.join(name), "text of other\n")?;
    }
    std::fs::write(
        data.join(".wissetty.toml"),
        format!(
            r#"
restricted = true

[session]
provider_id = "scripted"
model_id = "scripted"

[retry]
max_attempts = 1

[[providers]]
id = "scripted"
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
            provider.url
        ),
    )?;
    std::fs::write(
        data.join(".credentials.json"),
        r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
    )?;
    let (allowed, denied) = (work.display(), other.display());
    std::fs::write(
        data.join("permissions.yaml"),
        format!(
            r#"
policies:
  - permission: deny
    rule:
      read: "{denied}/**"
  - permission: deny
    rule:
      write: "{denied}/**"
  - permission: allow
    rule:
      read: "{allowed}"
  - permission: allow
    rule:
      read: "{allowed}/**"
  - permission: allow
    rule:
      write: "{allowed}/**"
  - permission: allow
    rule:
      command: "touch shell.txt"
      dir: "{allowed}"
"#
        ),
    )?;

    *provider.script.lock().unwrap() = calls
        .into_iter()
        .map(|call| Reply::Calls(vec![call]))
        .chain([Reply::Text("Done")])
        .collect();
    let output = Command::new(env!("CARGO_BIN_EXE_wissetty"))
        .args(["-p", "Work with the files"])
        .current_dir(&work)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .env("WISSETTY_CONFIG", &data)
        .envs(coverage_file())
        .stdin(Stdio::null())
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "The prompt failed: {}",
        String::from_utf8(output.stderr)?
    );

    let results = provider
        .take_requests()
        .last()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect();
    Ok(Run { work: files(&work)?, other: files(&other)?, results })
}

fn contents<const N: usize>(files: [(&str, &str); N]) -> BTreeMap<String, String> {
    files
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .into()
}

#[test]
fn test_reading_tools_take_the_path_without_parent_components() {
    let fixture = vec![
        ("read", json!({ "file_path": "link/../note.txt" })),
        (
            "fs_search",
            json!({ "pattern": "text", "path": "link/..", "output_mode": "content" }),
        ),
    ];

    let actual: Vec<_> = run(fixture)
        .unwrap()
        .results
        .iter()
        .map(|result| {
            (
                result.contains("text of work"),
                result.contains("text of other"),
            )
        })
        .collect();

    let expected = vec![(true, false), (true, false)];
    assert_eq!(actual, expected);
}

#[test]
fn test_changing_tools_take_the_path_without_parent_components() {
    let fixture = vec![
        ("read", json!({ "file_path": "link/../note.txt" })),
        (
            "patch",
            json!({ "file_path": "link/../note.txt", "old_string": "text", "new_string": "line" }),
        ),
        (
            "write",
            json!({ "file_path": "link/../new.txt", "content": "new\n" }),
        ),
        ("remove", json!({ "path": "link/../old.txt" })),
        (
            "shell",
            json!({ "command": "touch shell.txt", "cwd": "link/..", "description": "Creates a file" }),
        ),
    ];

    let run = run(fixture).unwrap();
    let actual = (run.work, run.other);

    let expected = (
        contents([
            ("new.txt", "new\n"),
            ("note.txt", "line of work\n"),
            ("shell.txt", ""),
        ]),
        contents([
            ("note.txt", "text of other\n"),
            ("old.txt", "text of other\n"),
        ]),
    );
    assert_eq!(actual, expected, "{:#?}", run.results);
}
