//! Runs the real binary in real git repositories with a scripted provider on
//! this machine, to check that an agent with its own worktree works only there.
//!
//! The tests in a terminal need tmux, and one needs ZSH; without them they are
//! skipped.
#![cfg(unix)]

mod scripted_provider;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;
use scripted_provider::{Provider, Reply};
use serde_json::{Value, json};
use tempfile::TempDir;

const TIME_LIMIT: Duration = Duration::from_secs(30);
/// Prompt of the interactive mode
const CHEVRON: &str = "\u{f013e}";
const REFUSED: &str = "cannot be changed while you work in the worktree";
const MISSING: &str = "does not exist any more";

/// A repository `app` with one commit, and a conversation in it
struct Session {
    dir: TempDir,
    root: PathBuf,
    provider: Provider,
    id: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.tmux_command().arg("kill-server").output();
    }
}

impl Session {
    fn new() -> anyhow::Result<Self> {
        let provider = Provider::start()?;
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut session = Self { dir, root, provider, id: String::new() };
        std::fs::create_dir_all(session.main().join("src"))?;
        std::fs::create_dir(session.root.join("home"))?;
        session.configure(true)?;
        std::fs::write(
            session.root.join("home/.credentials.json"),
            r#"[{"id":"scripted","auth_details":{"api_key":"test"}}]"#,
        )?;

        std::fs::write(session.main().join("code.txt"), "old line\n")?;
        std::fs::write(session.main().join("src/lib.txt"), "library\n")?;
        std::fs::write(session.main().join(".gitignore"), ".env\n")?;
        session.git(&session.main(), &["init", "-q", "-b", "main"]);
        session.commit(&session.main());
        session.id = session.run(&["conversation", "new"])?.trim().to_string();
        Ok(session)
    }

    /// Writes the configuration with the experiment on or off
    fn configure(&self, agent_worktree: bool) -> anyhow::Result<()> {
        std::fs::write(
            self.root.join("home/.wissetty.toml"),
            format!(
                r#"
agent_worktree = {agent_worktree}
fork_subagent = true
max_tool_failure_per_turn = 100

[session]
provider_id = "scripted"
model_id = "scripted"

[retry]
max_attempts = 1

[updates]
auto_update = false

[[providers]]
id = "scripted"
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
"#,
                self.provider.url
            ),
        )?;
        Ok(())
    }

    /// The main directory
    fn main(&self) -> PathBuf {
        self.root.join("app")
    }

    /// The worktree that the branch `feat/login` gets
    fn worktree(&self) -> PathBuf {
        self.root.join("app-feat-login")
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn commit(&self, dir: &Path) {
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "-m", "Work"]);
    }

    fn has_branch(&self) -> bool {
        self.git(&self.main(), &["branch", "--list", "feat/login"])
            .contains("feat/login")
    }

    /// The binary with nothing from the environment of the test
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wissetty"));
        command
            .args(args)
            .current_dir(self.main())
            .env_clear()
            .envs(coverage_file())
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.root.join("home"))
            .env("WISSETTY_CONFIG", self.root.join("home"))
            .stdin(Stdio::null());
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = self.output(args);
        let text = all_text(&output);
        anyhow::ensure!(output.status.success(), "{args:?} failed: {text}");
        Ok(text)
    }

    /// Runs `/worktree` with an action for the conversation, and returns
    /// whether it succeeded and what it printed
    fn worktree_command(&self, action: &[&str]) -> (bool, String) {
        let output = self.output(&[&["conversation", "worktree", &self.id], action].concat());
        (output.status.success(), all_text(&output))
    }

    /// Sends a prompt in a new process. The agent makes the calls one after the
    /// other. Returns the results of the calls of all agents in this order.
    fn prompt(&self, calls: Vec<(&'static str, Value)>) -> Vec<String> {
        let mut replies: Vec<_> = calls
            .into_iter()
            .map(|call| Reply::Calls(vec![call]))
            .collect();
        replies.push(Reply::Text("Done"));
        self.prompt_with(replies)
    }

    fn prompt_with(&self, replies: Vec<Reply>) -> Vec<String> {
        *self.provider.script.lock().unwrap() = replies;
        self.provider.take_requests();
        self.run(&["--conversation-id", &self.id, "-p", "Go on"])
            .unwrap();
        let requests = self.provider.take_requests();
        assert!(self.provider.script.lock().unwrap().is_empty());
        requests
            .iter()
            .filter_map(|messages| messages.last())
            .filter(|message| message["role"] == "tool")
            .map(text)
            .collect()
    }

    /// Lets the agent create the worktree and returns the result
    fn create(&self) -> String {
        self.prompt(vec![create()]).remove(0)
    }

    fn tmux_command(&self) -> Command {
        let mut command = Command::new("tmux");
        command
            .arg("-S")
            .arg(self.dir.path().join("socket"))
            .env_remove("TMUX");
        command
    }

    fn tmux(&self, args: &[&str]) -> String {
        let output = self.tmux_command().args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Continues the conversation in the interactive mode
    fn start_interactive(&self) {
        let program = env!("CARGO_BIN_EXE_wissetty");
        self.start_terminal(&format!("'{program}' --conversation-id {}", self.id));
        self.wait_for(CHEVRON);
    }

    /// Starts ZSH with only the plugin, without a conversation
    fn start_zsh(&self) {
        std::fs::write(
            self.root.join("home/.zshrc"),
            "autoload -Uz compinit && compinit -u\nPS1='ready> '\neval \"$($WISSETTY_BIN zsh plugin)\"\n",
        )
        .unwrap();
        self.start_terminal("zsh -d -i");
        self.wait_for("ready>");
    }

    /// Starts a program in the main directory, in its own tmux server
    fn start_terminal(&self, command: &str) {
        let output = self
            .tmux_command()
            .args(["-f", "/dev/null", "new-session", "-d"])
            .args(["-x", "180", "-y", "50"])
            .arg(command)
            .current_dir(self.main())
            .env_clear()
            .envs(coverage_file())
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", self.root.join("home"))
            .env("ZDOTDIR", self.root.join("home"))
            .env("WISSETTY_CONFIG", self.root.join("home"))
            .env("WISSETTY_BIN", env!("CARGO_BIN_EXE_wissetty"))
            .env("TERM", "xterm-256color")
            .env("LANG", "C.UTF-8")
            .output()
            .unwrap();
        assert!(output.status.success(), "tmux failed: {output:?}");
    }

    fn wait_for(&self, text: &str) {
        let start = Instant::now();
        loop {
            let screen = self.tmux(&["capture-pane", "-p", "-J", "-t", "%0"]);
            if screen.contains(text) {
                return;
            }
            assert!(
                start.elapsed() < TIME_LIMIT,
                "Waited for {text}\n--- screen ---\n{screen}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Types a line and waits for a text that follows
    fn line(&self, line: &str, answer: &str) {
        self.tmux(&["send-keys", "-t", "%0", "-l", line]);
        self.wait_for(line);
        self.tmux(&["send-keys", "-t", "%0", "Enter"]);
        self.wait_for(answer);
    }
}

fn all_text(output: &Output) -> String {
    let text = [output.stdout.as_slice(), output.stderr.as_slice()].concat();
    console::strip_ansi_codes(&String::from_utf8(text).unwrap()).to_string()
}

/// The text of a message, which is one text or a list of parts
fn text(message: &Value) -> String {
    let content = &message["content"];
    match content.as_array() {
        Some(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect(),
        None => content.as_str().unwrap_or_default().to_string(),
    }
}

/// Where a binary built for coverage writes its data. Without it the binary
/// leaves files in its working directory, which is a repository under test.
fn coverage_file() -> Option<(&'static str, std::ffi::OsString)> {
    let name = "LLVM_PROFILE_FILE";
    std::env::var_os(name).map(|file| (name, file))
}

fn has_tmux() -> bool {
    is_installed("tmux", "-V")
}

fn is_installed(program: &str, version: &str) -> bool {
    let found = Command::new(program).arg(version).output().is_ok();
    if !found {
        println!("Skipped, because {program} is not installed");
    }
    found
}

fn read_file(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn create() -> (&'static str, Value) {
    (
        "worktree",
        json!({ "action": "create", "branch": "feat/login" }),
    )
}

fn remove_worktree() -> (&'static str, Value) {
    ("worktree", json!({ "action": "remove" }))
}

fn write(path: impl AsRef<Path>) -> (&'static str, Value) {
    (
        "write",
        json!({ "file_path": path.as_ref(), "content": "new\n" }),
    )
}

fn read(path: impl AsRef<Path>) -> (&'static str, Value) {
    ("read", json!({ "file_path": path.as_ref() }))
}

fn shell(command: &str) -> (&'static str, Value) {
    (
        "shell",
        json!({ "command": command, "description": "Runs a command" }),
    )
}

fn patch(path: impl AsRef<Path>) -> (&'static str, Value) {
    (
        "patch",
        json!({ "file_path": path.as_ref(), "old_string": "old line", "new_string": "new line" }),
    )
}

/// Checks which texts contain a part, with the texts in the error
fn assert_all_contain(texts: &[String], part: &str) {
    for text in texts {
        assert!(text.contains(part), "{part} is missing in {text}");
    }
}

#[test]
fn test_experiment_is_off_by_default() {
    let fixture = Session::new().unwrap();
    let mut offered = vec![];
    for is_on in [false, true] {
        fixture.configure(is_on).unwrap();
        fixture.prompt(vec![]);
        offered.push(
            fixture
                .provider
                .tools
                .lock()
                .unwrap()
                .contains(&"worktree".to_string()),
        );
    }
    fixture.configure(false).unwrap();
    let (is_ok, message) = fixture.worktree_command(&[]);

    assert_eq!((offered, is_ok), (vec![false, true], false));
    assert!(message.contains("Turn it on with"), "{message}");
}

#[test]
fn test_agent_works_only_in_its_worktree() {
    let fixture = Session::new().unwrap();

    let results = fixture.prompt(vec![
        create(),
        write("new.txt"),
        read("code.txt"),
        patch("code.txt"),
        shell("pwd; cat new.txt"),
        (
            "fs_search",
            json!({ "pattern": "new line", "output_mode": "content" }),
        ),
        ("remove", json!({ "path": "src/lib.txt" })),
    ]);

    let worktree = fixture.worktree();
    let path = worktree.display().to_string();
    assert!(results[0].contains(&path), "{results:#?}");
    assert!(results[4].contains(&path), "{results:#?}");
    assert!(results[5].contains("code.txt"), "{results:#?}");
    let actual = (
        fixture.git(&fixture.main(), &["status", "--porcelain"]),
        fixture.git(&worktree, &["status", "--porcelain"]),
        fixture.git(&worktree, &["branch", "--show-current"]),
        read_file(worktree.join("code.txt")),
    );
    let expected = (
        String::new(),
        " M code.txt\n D src/lib.txt\n?? new.txt\n".to_string(),
        "feat/login\n".to_string(),
        Some("new line\n".to_string()),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_session_in_a_subdirectory_keeps_its_place() {
    let fixture = Session::new().unwrap();
    *fixture.provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![create()]),
        Reply::Calls(vec![write("new.txt")]),
        Reply::Text("Done"),
    ];

    let output = fixture
        .command(&["--conversation-id", &fixture.id, "-p", "Go on"])
        .current_dir(fixture.main().join("src"))
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    let actual = (
        fixture.worktree().join("src/new.txt").exists(),
        fixture.main().join("src/new.txt").exists(),
    );
    assert_eq!(actual, (true, false));
}

#[test]
fn test_creation_reports_changes_and_never_reuses() {
    let fixture = Session::new().unwrap();
    std::fs::write(fixture.main().join("code.txt"), "changed\n").unwrap();
    std::fs::write(fixture.main().join(".env"), "KEY=1\n").unwrap();
    // An existing branch, and an existing directory
    fixture.git(&fixture.main(), &["branch", "taken"]);
    std::fs::create_dir(fixture.root.join("app-full")).unwrap();

    let with = |branch: &str| ("worktree", json!({ "action": "create", "branch": branch }));
    let results = fixture.prompt(vec![with("taken"), with("full"), create(), with("second")]);

    assert!(results[2].contains("code.txt"), "{results:#?}");
    assert!(results[3].contains("already work"), "{results:#?}");
    let actual = (
        fixture.root.join("app-taken").exists(),
        std::fs::read_dir(fixture.root.join("app-full"))
            .unwrap()
            .count(),
        fixture.git(&fixture.main(), &["branch", "--format=%(refname:short)"]),
        read_file(fixture.worktree().join("code.txt")),
        fixture.worktree().join(".env").exists(),
    );
    let expected = (
        false,
        0,
        "feat/login\nmain\ntaken\n".to_string(),
        Some("old line\n".to_string()),
        false,
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_creation_needs_its_own_message() {
    let fixture = Session::new().unwrap();

    fixture.prompt_with(vec![
        Reply::Calls(vec![create(), write("new.txt")]),
        Reply::Text("Done"),
    ]);

    let actual = (
        fixture.worktree().exists(),
        fixture.main().join("new.txt").exists(),
        fixture.has_branch(),
    );
    assert_eq!(actual, (false, false, false));
}

/// Calls that try to change the main directory in every way
fn forbidden_changes(fixture: &Session) -> Vec<(&'static str, Value)> {
    let main = fixture.main();
    vec![
        write(main.join("absolute.txt")),
        write("../app/dots.txt"),
        write("link/linked.txt"),
        patch(main.join("code.txt")),
        (
            "multi_patch",
            json!({
                "file_path": main.join("code.txt"),
                "edits": [{ "old_string": "old line", "new_string": "new line" }],
            }),
        ),
        ("remove", json!({ "path": main.join("code.txt") })),
        ("undo", json!({ "path": main.join("code.txt") })),
    ]
}

#[test]
fn test_main_directory_can_be_read_but_not_changed() {
    let fixture = Session::new().unwrap();
    fixture.create();
    symlink(fixture.main(), fixture.worktree().join("link")).unwrap();

    let read_result = fixture.prompt(vec![read(fixture.main().join("code.txt"))]);
    let results = fixture.prompt(forbidden_changes(&fixture));

    assert_all_contain(&read_result, "old line");
    assert_eq!(results.len(), 7);
    assert_all_contain(&results, REFUSED);
    let actual = fixture.git(&fixture.main(), &["status", "--porcelain"]);
    assert_eq!(actual, "");
}

/// Checks that an agent started with this context has the worktree and the
/// same rules
fn check_other_agent(context: &str) {
    let fixture = Session::new().unwrap();
    fixture.create();
    symlink(fixture.main(), fixture.worktree().join("link")).unwrap();
    let task = json!({ "tasks": ["Work"], "agent_id": "wissetty", "context": context });
    let mut replies = vec![
        Reply::Calls(vec![("task", task)]),
        Reply::Calls(vec![shell("pwd")]),
        Reply::Calls(vec![write("inside.txt")]),
        Reply::Calls(vec![remove_worktree()]),
    ];
    replies.extend(
        forbidden_changes(&fixture)
            .into_iter()
            .map(|call| Reply::Calls(vec![call])),
    );
    replies.extend([Reply::Text("Finished"), Reply::Text("Done")]);

    let results = fixture.prompt_with(replies);

    let worktree = fixture.worktree();
    assert!(
        results[0].contains(&worktree.display().to_string()),
        "{results:#?}"
    );
    assert_all_contain(&results[3..10], REFUSED);
    let actual = (
        worktree.join("inside.txt").exists(),
        fixture.git(&fixture.main(), &["status", "--porcelain"]),
    );
    assert_eq!(actual, (true, String::new()), "{results:#?}");
}

#[test]
fn test_subagent_works_in_the_worktree() {
    check_other_agent("fresh");
}

#[test]
fn test_fork_works_in_the_worktree() {
    check_other_agent("fork");
}

#[test]
fn test_worktree_survives_an_interrupt_and_a_compaction() {
    let fixture = Session::new().unwrap();
    let main_file = fixture.main().join("absolute.txt");

    // The turn is interrupted while it waits for the answer after the creation
    let script = fixture.provider.script.clone();
    *script.lock().unwrap() = vec![Reply::Calls(vec![create()])];
    let mut child = fixture
        .command(&["--conversation-id", &fixture.id, "-p", "Go on"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let guard = loop {
        assert!(start.elapsed() < TIME_LIMIT, "No worktree was created");
        let guard = script.lock().unwrap();
        if guard.is_empty() {
            break guard;
        }
        drop(guard);
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut requests = 0;
    while requests < 2 {
        assert!(
            start.elapsed() < TIME_LIMIT,
            "No request after the creation"
        );
        requests += fixture.provider.take_requests().len();
        std::thread::sleep(Duration::from_millis(20));
    }
    let interrupt = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupt.success());
    child.wait().unwrap();
    // The waiting request of the ended process gets this answer
    let mut guard = guard;
    guard.push(Reply::Refuse);
    drop(guard);
    while !script.lock().unwrap().is_empty() {
        assert!(start.elapsed() < TIME_LIMIT, "The request was not answered");
        std::thread::sleep(Duration::from_millis(20));
    }

    let after_interrupt = fixture.prompt(vec![shell("pwd"), write(&main_file)]);
    fixture
        .run(&["conversation", "compact", &fixture.id])
        .unwrap();
    let after_compaction = fixture.prompt(vec![shell("pwd"), write(&main_file)]);

    let path = fixture.worktree().display().to_string();
    for results in [after_interrupt, after_compaction] {
        assert!(results[0].contains(&path), "{results:#?}");
        assert!(results[1].contains(REFUSED), "{results:#?}");
    }
    assert!(!main_file.exists());
}

#[test]
fn test_system_prompt_names_the_worktree_in_the_next_turn() {
    let fixture = Session::new().unwrap();
    fixture.create();
    *fixture.provider.script.lock().unwrap() = vec![Reply::Text("Done")];

    fixture
        .run(&["--conversation-id", &fixture.id, "-p", "Go on"])
        .unwrap();

    let requests = fixture.provider.take_requests();
    let system: String = requests[0]
        .iter()
        .filter(|message| message["role"] == "system")
        .map(text)
        .collect();
    let rule = format!(
        "You work in your own git worktree {}",
        fixture.worktree().display()
    );
    assert!(system.contains(&rule), "{system}");
}

#[test]
fn test_missing_worktree_blocks_changes_until_the_user_leaves() {
    let fixture = Session::new().unwrap();
    fixture.create();
    std::fs::remove_dir_all(fixture.worktree()).unwrap();

    let blocked = fixture.prompt(vec![write("new.txt"), shell("touch shell.txt")]);
    let (_, shown) = fixture.worktree_command(&[]);
    let (is_left, _) = fixture.worktree_command(&["leave"]);
    let was_changed = !fixture
        .git(&fixture.main(), &["status", "--porcelain"])
        .is_empty();
    fixture.prompt(vec![write("new.txt"), shell("touch shell.txt")]);

    assert_all_contain(&blocked, MISSING);
    assert!(shown.contains("/worktree leave"), "{shown}");
    let actual = (
        is_left,
        was_changed,
        fixture.git(&fixture.main(), &["status", "--porcelain"]),
    );
    let expected = (true, false, "?? new.txt\n?? shell.txt\n".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_agent_removes_only_a_worktree_without_losses() {
    let fixture = Session::new().unwrap();
    std::fs::write(fixture.main().join(".env"), "KEY=1\n").unwrap();
    std::fs::write(fixture.main().join(".worktreeinclude"), ".env\n").unwrap();
    fixture.commit(&fixture.main());
    let worktree = fixture.worktree();

    fixture.prompt(vec![create(), write("new.txt")]);
    let copied = read_file(worktree.join(".env"));
    let untracked = fixture.prompt(vec![remove_worktree()]);
    fixture.commit(&worktree);
    std::fs::write(worktree.join(".env"), "KEY=2\n").unwrap();
    let changed_copy = fixture.prompt(vec![remove_worktree()]);
    let still_exists = worktree.exists();
    std::fs::write(worktree.join(".env"), "KEY=1\n").unwrap();
    let removed = fixture.prompt(vec![remove_worktree(), shell("pwd")]);

    assert_eq!(copied, Some("KEY=1\n".to_string()));
    assert_all_contain(&untracked, "new.txt");
    assert_all_contain(&changed_copy, "changed copy: .env");
    assert!(removed[0].contains("worktree_removed"), "{removed:#?}");
    assert!(!removed[1].contains("app-feat-login"), "{removed:#?}");
    let actual = (still_exists, worktree.exists(), fixture.has_branch());
    assert_eq!(actual, (true, false, true));
}

#[test]
fn test_user_sees_what_was_refused() {
    let fixture = Session::new().unwrap();
    fixture.prompt(vec![create(), write("new.txt")]);
    *fixture.provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![write(fixture.main().join("absolute.txt"))]),
        Reply::Calls(vec![remove_worktree()]),
        Reply::Text("Done"),
    ];

    let actual = fixture
        .run(&["--conversation-id", &fixture.id, "-p", "Go on"])
        .unwrap();

    assert!(actual.contains("Refused"), "{actual}");
    assert!(actual.contains("Worktree kept"), "{actual}");
}

#[test]
fn test_leave_works_after_the_experiment_is_turned_off() {
    let fixture = Session::new().unwrap();
    fixture.create();
    fixture.configure(false).unwrap();

    // The rules stay in force
    let refused = fixture.prompt(vec![write(fixture.main().join("absolute.txt"))]);
    let (_, shown) = fixture.worktree_command(&[]);
    let (is_left, message) = fixture.worktree_command(&["leave"]);
    fixture.prompt(vec![write("new.txt")]);

    assert_all_contain(&refused, REFUSED);
    assert!(shown.contains("app-feat-login"), "{shown}");
    assert!(is_left, "{message}");
    let actual = (
        fixture.worktree().exists(),
        fixture.worktree().join("new.txt").exists(),
        fixture.main().join("new.txt").exists(),
    );
    assert_eq!(actual, (true, false, true));
}

#[test]
fn test_remove_without_a_terminal_keeps_what_would_be_lost() {
    let fixture = Session::new().unwrap();
    fixture.prompt(vec![create(), write("new.txt")]);

    let (is_ok, message) = fixture.worktree_command(&["remove"]);
    let kept = fixture.worktree().join("new.txt").exists();
    std::fs::remove_file(fixture.worktree().join("new.txt")).unwrap();
    let (is_removed, _) = fixture.worktree_command(&["remove"]);

    assert!(message.contains("new.txt"), "{message}");
    let actual = (is_ok, kept, is_removed, fixture.worktree().exists());
    assert_eq!(actual, (false, true, true, false));
}

#[test]
fn test_user_confirms_what_is_lost() {
    if !has_tmux() {
        return;
    }
    let fixture = Session::new().unwrap();
    fixture.prompt(vec![create(), write("precious.txt")]);
    let file = fixture.worktree().join("precious.txt");

    fixture.start_interactive();
    fixture.line("/worktree", "feat/login");
    fixture.line("/worktree remove", "Remove the worktree anyway?");
    fixture.wait_for("precious.txt");
    fixture.tmux(&["send-keys", "-t", "%0", "n"]);
    fixture.tmux(&["send-keys", "-t", "%0", "Enter"]);
    fixture.wait_for("The worktree is kept");
    let kept = file.exists();
    fixture.tmux(&["send-keys", "-t", "%0", "C-l"]);
    fixture.line("/worktree remove", "Remove the worktree anyway?");
    fixture.tmux(&["send-keys", "-t", "%0", "y"]);
    fixture.tmux(&["send-keys", "-t", "%0", "Enter"]);
    fixture.wait_for("is kept, and the agent works in");

    let actual = (kept, fixture.worktree().exists(), fixture.has_branch());
    assert_eq!(actual, (true, false, true));
}

#[test]
fn test_worktree_at_the_zsh_prompt() {
    if !has_tmux() || !is_installed("zsh", "--version") {
        return;
    }
    let fixture = Session::new().unwrap();
    let file = fixture.worktree().join("precious.txt");

    fixture.start_zsh();
    *fixture.provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![create()]),
        Reply::Calls(vec![write("precious.txt")]),
        Reply::Text("Created it"),
    ];
    fixture.line(": Use a worktree", "Created it");
    fixture.line(":worktree", "ACTIVE WORKTREE");
    fixture.line(":worktree remove", "Remove the worktree anyway?");
    fixture.wait_for("precious.txt");
    fixture.tmux(&["send-keys", "-t", "%0", "n"]);
    fixture.tmux(&["send-keys", "-t", "%0", "Enter"]);
    fixture.wait_for("The worktree is kept");
    fixture.line(":worktree leave", "The agent works in");
    *fixture.provider.script.lock().unwrap() = vec![
        Reply::Calls(vec![write("after.txt")]),
        Reply::Text("Wrote it"),
    ];
    fixture.line(": Go on", "Wrote it");

    let actual = (
        file.exists(),
        fixture.main().join("precious.txt").exists(),
        fixture.worktree().join("after.txt").exists(),
        fixture.main().join("after.txt").exists(),
    );
    assert_eq!(actual, (true, false, false, true));
}
