//! Runs the real binary through long conversations with a scripted provider on
//! this machine, to check what the provider receives after an automatic and
//! after a manual compaction.
#![cfg(unix)]

mod scripted_provider;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Beginning of every summary message
const SUMMARY: &str = "Use the following summary of our earlier work";

/// Conversation of the real binary in its own directory
struct Session {
    dir: TempDir,
    root: PathBuf,
    provider: Provider,
    id: String,
}

impl Session {
    fn new() -> anyhow::Result<Self> {
        Self::with_setting("")
    }

    /// Starts a conversation with one more line in the configuration
    fn with_setting(setting: &str) -> anyhow::Result<Self> {
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        std::fs::create_dir(root.join("work"))?;
        for index in 0..60 {
            std::fs::write(root.join(format!("work/{index:02}.txt")), "x".repeat(1_500))?;
        }
        std::fs::write(
            root.join(".wissetty.toml"),
            format!(
                r#"
{setting}
[session]
provider_id = "scripted"
model_id = "scripted"

[compact]
message_threshold = 40

[retry]
max_attempts = 1

[[providers]]
id = "scripted"
url = "{url}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
                url = provider.url
            ),
        )?;
        std::fs::write(
            root.join(".credentials.json"),
            r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
        )?;

        let mut session = Self { dir, root, provider, id: String::new() };
        session.id = session.run(&["conversation", "new"])?.trim().to_string();
        Ok(session)
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Runs the binary with nothing from the environment of the test and
    /// returns its output
    fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_wissetty"))
            .args(args)
            .current_dir(self.work())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.dir.path())
            .env("WISSETTY_CONFIG", &self.root)
            .stdin(Stdio::null())
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8(output.stderr)?
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    /// Sends a prompt that the provider answers with the given replies
    fn prompt(&self, text: &str, replies: Vec<Reply>) -> anyhow::Result<String> {
        *self.provider.script.lock().unwrap() = replies;
        self.run(&["--conversation-id", &self.id, "-p", text])
    }

    /// Compacts after a prompt with six steps. The provider answers a request
    /// for the summary with the reply.
    fn compact_after_work(&self, reply: Reply) -> anyhow::Result<String> {
        let mut replies: Vec<_> = (0..6).map(|index| read(&self.work(), index, 1)).collect();
        replies.push(Reply::Text("Done"));
        self.prompt("Do the task", replies)?;
        *self.provider.script.lock().unwrap() = vec![reply];
        self.run(&["conversation", "compact", &self.id])
    }

    /// Text of the summary in the request for one more prompt
    fn next_summary(&self) -> anyhow::Result<String> {
        self.provider.take_requests();
        self.prompt("Go on", vec![Reply::Text("Finished")])?;
        let requests = self.provider.take_requests();
        requests
            .iter()
            .flatten()
            .map(text)
            .find(|text| text.starts_with(SUMMARY))
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("There is no summary"))
    }

    /// Messages of the stored conversation
    fn stored(&self) -> anyhow::Result<Vec<Value>> {
        self.run(&["conversation", "dump", &self.id])?;
        let path = std::fs::read_dir(self.work())?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(|path| path.to_string_lossy().ends_with("-dump.json"))
            .ok_or_else(|| anyhow::anyhow!("There is no dump"))?;
        let dump: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        std::fs::remove_file(path)?;
        let conversation = dump.get("conversation").unwrap_or(&dump);
        serde_json::from_value(conversation["context"]["messages"].clone()).map_err(Into::into)
    }
}

/// A reply that reads one of the files, with the given number of parallel
/// calls. Every reply needs another file, because the agent is warned about
/// loops.
fn read(dir: &Path, file: usize, calls: usize) -> Reply {
    let path = dir.join(format!("{file:02}.txt"));
    Reply::Calls(vec![("read", json!({ "file_path": path })); calls])
}

fn text(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

/// One letter for each message: the first of its role, or `S` for a summary
fn layout(messages: &[Value]) -> String {
    messages
        .iter()
        .map(|message| match message["role"].as_str().unwrap() {
            "user" if text(message).starts_with(SUMMARY) => 'S',
            role => role.chars().next().unwrap(),
        })
        .collect()
}

#[test]
fn test_automatic_compactions_are_spaced_and_keep_the_recent_half() {
    let fixture = Session::new().unwrap();
    // Every third response has parallel calls
    let mut replies: Vec<_> = (0..60)
        .map(|index| read(&fixture.work(), index, if index % 3 == 0 { 2 } else { 1 }))
        .collect();
    replies.push(Reply::Text("Done"));

    // The provider refuses a request with an incomplete tool call
    fixture.prompt("Do the task", replies).unwrap();

    let requests = fixture.provider.take_requests();
    assert_eq!(requests.len(), 61);
    let mut compactions = vec![];
    for (index, pair) in requests.windows(2).enumerate() {
        let (before, after) = (&pair[0], &pair[1]);
        if after.len() >= before.len() {
            continue;
        }
        compactions.push(index);
        // The compaction runs before the request, so it also saw the answer to
        // `before` and its one or two results
        let new_results = if index % 3 == 0 { 2 } else { 1 };
        assert!(before.len() + 1 + new_results >= 40);
        let results = |messages: &[Value]| layout(messages).matches('t').count();
        let (all, kept) = (results(before) + new_results, results(after));
        assert!(kept * 2 >= all, "{}", layout(after));
        assert!(kept < all, "{}", layout(after));
        // The prompt stays, with a single summary behind it
        assert!(layout(after).starts_with("ssuSa"), "{}", layout(after));
    }

    assert!(compactions.len() >= 3, "{compactions:?}");
    let shortest = compactions
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .min()
        .unwrap();
    assert!(shortest >= 4, "{compactions:?}");
}

#[test]
fn test_manual_compaction_summarizes_all_but_the_recent_messages() {
    let fixture = Session::new().unwrap();
    let work = fixture.work();
    fixture
        .prompt(
            "Start",
            vec![
                read(&work, 99, 1),
                Reply::Calls(vec![(
                    "shell",
                    json!({ "command": "exit 3", "description": "Fails" }),
                )]),
                Reply::Text("Two steps failed"),
            ],
        )
        .unwrap();
    // Two prompts without an answer, followed by a correction
    for _ in 0..2 {
        assert!(
            fixture
                .prompt("Read ten files", vec![Reply::Refuse])
                .is_err()
        );
    }
    let mut replies: Vec<_> = (0..8).map(|index| read(&work, index, 1)).collect();
    replies.push(Reply::Text("Done"));
    fixture.prompt("Correction: only eight", replies).unwrap();
    let before = fixture.stored().unwrap();
    fixture.provider.take_requests();

    let report = fixture
        .run(&["conversation", "compact", &fixture.id])
        .unwrap();

    // Of 28 messages 7 stay, because a call is kept with its result
    let after = fixture.stored().unwrap();
    assert_eq!((before.len(), after.len()), (28, 11));

    // The large results are most of the content, so the size of the stored
    // messages shows the real reduction
    let size = |messages: &[Value]| serde_json::to_string(messages).unwrap().len() as f64;
    let reduction = 100.0 * (1.0 - size(&after) / size(&before));
    let numbers: Vec<f64> = report
        .split_whitespace()
        .filter_map(|word| word.strip_suffix('%')?.parse().ok())
        .collect();
    assert_eq!(numbers[1], 60.7);
    assert!(
        (numbers[0] - reduction).abs() < 10.0,
        "{report} but measured {reduction}"
    );

    // The next prompt is sent with the summary and is answered
    fixture
        .prompt("Go on", vec![Reply::Text("Finished")])
        .unwrap();
    let requests = fixture.provider.take_requests();
    let request = requests.first().unwrap();
    assert_eq!(layout(request), "ssuSatatatau");

    let summary = text(request.get(3).unwrap());
    let actual: Vec<_> = summary
        .lines()
        .skip_while(|line| *line != "## Summary")
        .take_while(|line| *line != "---")
        .filter(|line| !line.trim().is_empty() && !line.starts_with("<system_date>"))
        .map(str::trim_end)
        .collect();
    let expected = vec![
        "## Summary",
        "### 1. Assistant",
        "**Read:** `99.txt` (failed)",
        "**Execute:** (exit code 3)",
        "```",
        "exit 3",
        "```",
        "````",
        "Two steps failed",
        "````",
        "### 2. User",
        "````",
        "<feedback>Read ten files</feedback>",
        "````",
        "````",
        "<feedback>Correction: only eight</feedback>",
        "````",
        "### 3. Assistant",
        "**Read:** `00.txt`",
        "**Read:** `01.txt`",
        "**Read:** `02.txt`",
        "**Read:** `03.txt`",
        "**Read:** `04.txt`",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_manual_compaction_keeps_an_attached_file_without_an_answer() {
    let fixture = Session::new().unwrap();
    std::fs::write(fixture.work().join("notes.txt"), "Use port 4711").unwrap();
    for _ in 0..8 {
        fixture.prompt("Hello", vec![Reply::Text("Hi")]).unwrap();
    }
    let refused = fixture.prompt("Explain @[notes.txt]", vec![Reply::Refuse]);
    assert!(refused.is_err());

    fixture
        .run(&["conversation", "compact", &fixture.id])
        .unwrap();

    fixture.provider.take_requests();
    fixture
        .prompt("Go on", vec![Reply::Text("Finished")])
        .unwrap();
    let requests = fixture.provider.take_requests();
    let request = requests.first().unwrap();
    assert!(layout(request).contains('S'), "{}", layout(request));
    let actual = request
        .iter()
        .filter(|message| text(message).contains("Use port 4711"))
        .count();
    let expected = 1;
    assert_eq!(actual, expected);
}

#[test]
fn test_model_writes_notes_for_a_manual_compaction() {
    let fixture = Session::with_setting("model_summary = true").unwrap();

    let report = fixture
        .compact_after_work(Reply::Text("Chose SQLite"))
        .unwrap();

    // The request repeats the last one, so that the prompt cache is used
    let mut bodies = std::mem::take(&mut *fixture.provider.bodies.lock().unwrap());
    let mut actual = bodies.pop().unwrap();
    let mut expected = bodies.pop().unwrap();
    let added = actual["messages"]
        .as_array_mut()
        .unwrap()
        .split_off(expected["messages"].as_array().unwrap().len());
    assert_eq!(layout(&added), "au");
    assert_eq!(text(&added[0]), "Done");
    assert!(text(&added[1]).contains("about to be shortened"));
    assert_eq!(actual.take(), expected.take());

    let summary = fixture.next_summary().unwrap();
    assert!(!report.contains("without the model"), "{report}");
    assert!(
        summary.contains("<notes>\nChose SQLite\n</notes>"),
        "{summary}"
    );
    assert!(summary.contains("**Read:** `00.txt`"), "{summary}");
}

#[test]
fn test_failed_notes_do_not_stop_a_manual_compaction() {
    let replies = [
        (Reply::Refuse, "the request failed"),
        (
            Reply::Calls(vec![("read", json!({ "file_path": "/none" }))]),
            "the model called a tool",
        ),
    ];
    for (reply, reason) in replies {
        let fixture = Session::with_setting("model_summary = true").unwrap();

        let report = fixture.compact_after_work(reply).unwrap();

        let summary = fixture.next_summary().unwrap();
        assert!(report.contains(reason), "{report}");
        assert!(!summary.contains("<notes>"), "{summary}");
        assert!(summary.contains("**Read:** `00.txt`"), "{summary}");
    }
}

#[test]
fn test_manual_compaction_sends_no_request_by_default() {
    let fixture = Session::new().unwrap();

    let report = fixture.compact_after_work(Reply::Text("Unused")).unwrap();

    let actual = fixture.provider.take_requests().len();
    let expected = 7;
    assert_eq!(actual, expected);
    assert!(!report.contains("without the model"), "{report}");
}
