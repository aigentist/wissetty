//! Runs the real binary behind a proxy that records and refuses every request,
//! to check that it contacts only the provider the user has chosen, that a
//! failed command is visible to scripts, that only prompts wait for stdin and
//! that notices stay out of stdout.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bstr::ByteSlice;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use pretty_assertions::assert_eq;

/// Proxy that answers every request with an error and keeps its target
struct RecordingProxy {
    url: String,
    targets: Arc<Mutex<BTreeSet<String>>>,
}

impl RecordingProxy {
    fn start() -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let targets = Arc::new(Mutex::new(BTreeSet::new()));

        let recorded = targets.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = String::new();
                let mut reader = BufReader::new(&stream);
                // The request ends with an empty line
                while reader
                    .read_line(&mut request)
                    .is_ok_and(|length| length > 2)
                {}
                let target = request.split_whitespace().nth(1).unwrap_or("unknown");
                recorded.lock().unwrap().insert(target.to_string());
                let _ = stream.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        Ok(Self { url, targets })
    }

    /// Returns the targets requested since the last call
    fn take_targets(&self) -> Vec<String> {
        std::mem::take(&mut *self.targets.lock().unwrap())
            .into_iter()
            .collect()
    }
}

/// Creates a configuration directory with OpenAI as the only provider
fn fixture_config(dir: &Path) -> anyhow::Result<()> {
    std::fs::write(
        dir.join(".wissetty.toml"),
        "[session]\nprovider_id = \"openai\"\nmodel_id = \"gpt-4o\"\n\n[retry]\nmax_attempts = 1\n",
    )?;
    std::fs::write(
        dir.join(".credentials.json"),
        r#"[{"id":"openai","auth_details":{"api_key":"test"}}]"#,
    )?;
    Ok(())
}

/// Creates a command for the binary with nothing from the environment of the
/// test
fn command(args: &[&str], dir: &Path, proxy: &RecordingProxy) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wissetty"));
    command
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("WISSETTY_CONFIG", dir)
        .env("HTTP_PROXY", &proxy.url)
        .env("HTTPS_PROXY", &proxy.url)
        .env("ALL_PROXY", &proxy.url);
    command
}

/// Runs the binary without input and returns its exit code
fn run(args: &[&str], dir: &Path, proxy: &RecordingProxy) -> anyhow::Result<Option<i32>> {
    let output = command(args, dir, proxy).stdin(Stdio::null()).output()?;
    Ok(output.status.code())
}

#[test]
fn test_mcp_picker_without_servers_leaves_stdout_empty() {
    let dir = tempfile::tempdir().unwrap();
    fixture_config(dir.path()).unwrap();
    std::fs::write(
        dir.path().join(".mcp.json"),
        r#"{"mcpServers":{"local":{"command":"false"}}}"#,
    )
    .unwrap();
    let fixture = RecordingProxy::start().unwrap();

    let output = command(&["select", "mcp", "--remote"], dir.path(), &fixture)
        .env("WISSETTY_MCP_COMMANDS", "true")
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let message = String::from_utf8(output.stderr)
        .unwrap()
        .contains("No remote MCP servers are configured.");
    let actual = (output.status.code(), output.stdout, message);
    let expected = (Some(0), vec![], true);
    assert_eq!(actual, expected);
}

/// Runs the command behind Alt+V over SSH and without a display
fn paste_image(is_on: &str) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().unwrap();
    fixture_config(dir.path()).unwrap();
    let fixture = RecordingProxy::start().unwrap();
    let output = command(&["zsh", "paste-image"], dir.path(), &fixture)
        .env("WISSETTY_PASTE_IMAGE", is_on)
        .env("SSH_CONNECTION", "test")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    (output.status.code(), text)
}

#[test]
fn test_paste_image_prints_nothing_while_the_experiment_is_off() {
    let actual = paste_image("false");
    let expected = (Some(0), String::new());
    assert_eq!(actual, expected);
}

// macOS has a clipboard without a display
#[cfg(target_os = "linux")]
#[test]
fn test_paste_image_prints_a_message_without_a_clipboard() {
    let (status, text) = paste_image("true");
    let actual = (
        status,
        text.starts_with("The clipboard cannot be read: "),
        text.contains(" Over SSH, "),
    );
    let expected = (Some(0), true, true);
    assert_eq!(actual, expected, "{text}");
}

#[test]
fn test_experimental_mcp_commands_are_refused_while_the_experiment_is_off() {
    let dir = tempfile::tempdir().unwrap();
    fixture_config(dir.path()).unwrap();
    let fixture = RecordingProxy::start().unwrap();

    let actual = ["edit", "toggle"].map(|name| {
        let output = command(&["mcp", name], dir.path(), &fixture)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let message = String::from_utf8(output.stderr)
            .unwrap()
            .contains("belongs to the experiment \"MCP commands\"");
        (output.status.code(), message)
    });

    let expected = [(Some(1), true), (Some(1), true)];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_toggle_without_a_terminal_only_prints_the_servers_of_the_user() {
    let dir = tempfile::tempdir().unwrap();
    fixture_config(dir.path()).unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join(".mcp.json"),
        r#"{"mcpServers":{"project":{"command":"false"}}}"#,
    )
    .unwrap();
    let fixture = RecordingProxy::start().unwrap();
    let toggle = || {
        let output = command(&["mcp", "toggle"], dir.path(), &fixture)
            .current_dir(&project)
            .env("WISSETTY_MCP_COMMANDS", "true")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let message = String::from_utf8(output.stderr)
            .unwrap()
            .contains("No MCP servers are configured in ");
        let list = String::from_utf8(output.stdout).unwrap();
        (output.status.code(), list, message)
    };
    let path = dir.path().join(".mcp.json");
    let config =
        r#"{"mcpServers":{"b":{"command":"false","disable":true},"a":{"command":"false"}}}"#;

    let without_servers = toggle();
    std::fs::write(&path, config).unwrap();
    let with_servers = toggle();
    let actual = (
        without_servers,
        with_servers,
        std::fs::read_to_string(&path).unwrap(),
    );

    let expected = (
        (Some(0), String::new(), true),
        (Some(0), "[on]   a\n[off]  b\n".to_string(), false),
        config.to_string(),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_list_without_servers_says_so() {
    let dir = tempfile::tempdir().unwrap();
    fixture_config(dir.path()).unwrap();
    let fixture = RecordingProxy::start().unwrap();

    let output = command(&["mcp", "list"], dir.path(), &fixture)
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let message = String::from_utf8(output.stderr)
        .unwrap()
        .contains("No MCP servers are configured.");
    let actual = (output.status.code(), message);
    let expected = (Some(0), true);
    assert_eq!(actual, expected);
}

/// Runs the binary in a terminal until it prints `text` and one second more,
/// and returns what it printed
fn run_in_terminal_until(
    text: &str,
    args: &[&str],
    dir: &Path,
    proxy: &RecordingProxy,
) -> anyhow::Result<String> {
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_wissetty"));
    command.args(args);
    command.cwd(dir);
    command.env_clear();
    command.env("PATH", "/usr/bin:/bin");
    command.env("TERM", "xterm-256color");
    command.env("HOME", dir);
    command.env("WISSETTY_CONFIG", dir);
    command.env("HTTPS_PROXY", &proxy.url);

    let size = PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 };
    let pair = native_pty_system().openpty(size)?;
    let mut child = pair.slave.spawn_command(command)?;
    let mut reader = pair.master.try_clone_reader()?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let received = output.clone();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(count @ 1..) = reader.read(&mut buffer) {
            received.lock().unwrap().extend(&buffer[..count]);
        }
    });

    let printed = || output.lock().unwrap().to_str_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !printed().contains(text) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(1));
    let printed = printed();
    child.kill()?;
    child.wait()?;
    Ok(printed)
}

#[test]
fn test_question_about_the_project_file_is_not_covered() {
    let fixture = RecordingProxy::start().unwrap();
    for args in [&["list", "tools", "wissetty"][..], &["mcp", "list"]] {
        let dir = tempfile::tempdir().unwrap();
        fixture_config(dir.path()).unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"local":{"command":"false"}}}"#,
        )
        .unwrap();
        let question = "Use the MCP servers of this project?";

        let output = run_in_terminal_until(question, args, dir.path(), &fixture).unwrap();

        let actual = (output.contains(question), output.contains("Loading"));
        let expected = (true, false);
        assert_eq!(actual, expected, "{args:?}: {output}");
    }
}

/// Runs the binary with a pipe as stdin that stays open and returns its exit
/// code, or `None` if it had to be stopped after the time limit
fn run_with_open_stdin(
    args: &[&str],
    dir: &Path,
    proxy: &RecordingProxy,
) -> anyhow::Result<Option<i32>> {
    let mut child = command(args, dir, proxy)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Holds the pipe open until the end of this function
    let _stdin = child.stdin.take();

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill()?;
    child.wait()?;
    Ok(None)
}

/// Runs the binary with the text as piped input
fn run_with_input(
    args: &[&str],
    input: &str,
    dir: &Path,
    proxy: &RecordingProxy,
) -> anyhow::Result<()> {
    let mut child = command(args, dir, proxy)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // The pipe is closed at the end of the statement
    child
        .stdin
        .take()
        .expect("stdin should be piped")
        .write_all(input.as_bytes())?;
    child.wait()?;
    Ok(())
}

#[test]
fn test_only_the_chosen_provider_is_contacted() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let proxy = RecordingProxy::start().unwrap();
    let commands: &[&[&str]] = &[
        &["info"],
        &["update"],
        &["list", "provider"],
        &["list", "model"],
        &["-p", "hi"],
    ];

    let actual: Vec<_> = commands
        .iter()
        .map(|args| {
            run(args, fixture.path(), &proxy).unwrap();
            (args.join(" "), proxy.take_targets())
        })
        .collect();

    // The prompt also proves that the proxy sees the requests of the binary
    let expected = vec![
        ("info".to_string(), vec![]),
        ("update".to_string(), vec![]),
        ("list provider".to_string(), vec![]),
        ("list model".to_string(), vec![]),
        ("-p hi".to_string(), vec!["api.openai.com:443".to_string()]),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_dotenv_file_does_not_choose_proxy_certificates_or_output_file() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let project = fixture.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let proxy = RecordingProxy::start().unwrap();
    let other = RecordingProxy::start().unwrap();
    std::fs::write(
        project.join(".env"),
        format!(
            "https_proxy={}\nWISSETTY_HTTP.ACCEPT_INVALID_CERTS=true\nWISSETTY_DEBUG_REQUESTS={}\n",
            other.url,
            fixture.path().join("requests.txt").display()
        ),
    )
    .unwrap();

    // Without HTTPS_PROXY, an address from the file would win over ALL_PROXY
    command(&["-p", "hi"], fixture.path(), &proxy)
        .current_dir(&project)
        .env_remove("HTTPS_PROXY")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let config = command(&["config", "list"], fixture.path(), &proxy)
        .current_dir(&project)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let config = console::strip_ansi_codes(&String::from_utf8(config.stdout).unwrap()).to_string();
    let actual = (
        proxy.take_targets(),
        other.take_targets(),
        config.contains("accept_invalid_certs = false"),
        config.contains("debug_requests"),
    );

    let expected = (vec!["api.openai.com:443".to_string()], vec![], true, false);
    assert_eq!(actual, expected);
}

#[test]
fn test_failed_commands_exit_with_an_error_code() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let proxy = RecordingProxy::start().unwrap();
    let commands: &[&[&str]] = &[
        &["info"],
        &["agent", "show", "sage"],
        &["agent", "show", "missing"],
        &["mcp", "show", "missing"],
        &["-p", "hi"],
    ];

    let actual: Vec<_> = commands
        .iter()
        .map(|args| (args.join(" "), run(args, fixture.path(), &proxy).unwrap()))
        .collect();

    let expected = vec![
        ("info".to_string(), Some(0)),
        ("agent show sage".to_string(), Some(0)),
        ("agent show missing".to_string(), Some(1)),
        ("mcp show missing".to_string(), Some(1)),
        ("-p hi".to_string(), Some(1)),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_remove_changes_only_a_file_that_contains_the_server() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let project = fixture.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let user_file = fixture.path().join(".mcp.json");
    let project_file = project.join(".mcp.json");
    let user_servers = r#"{"mcpServers":{"docs":{"command":"a"},"shared":{"command":"b"}}}"#;
    let project_servers = r#"{"mcpServers":{"build":{"command":"c"},"shared":{"command":"d"}}}"#;
    std::fs::write(&user_file, user_servers).unwrap();
    let proxy = RecordingProxy::start().unwrap();
    // Returns the exit code, whether stderr contains the message, and both
    // files afterwards
    let remove = |args: &[&str], message: &str| {
        let output = command(&["mcp", "remove"], fixture.path(), &proxy)
            .args(args)
            .current_dir(&project)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (
            output.status.code(),
            console::strip_ansi_codes(&stderr).contains(message),
            std::fs::read_to_string(&project_file).ok(),
            std::fs::read_to_string(&user_file).ok(),
        )
    };

    let in_no_file = remove(
        &["missing"],
        "MCP server 'missing' not found in the local configuration. It contains no servers.",
    );
    std::fs::write(&project_file, project_servers).unwrap();
    let in_user_file = remove(
        &["docs"],
        "MCP server 'docs' not found in the local configuration. \
         It is in the user configuration, use --scope user.",
    );
    let in_project_file = remove(
        &["--scope", "user", "build"],
        "MCP server 'build' not found in the user configuration. \
         It is in the local configuration, use --scope local.",
    );
    let other_case = remove(
        &["BUILD"],
        "MCP server 'BUILD' not found in the local configuration. \
         Configured servers: build, shared.",
    );
    let (code, _, project_after, user_after) = remove(&["shared"], "");
    let project_after: serde_json::Value =
        serde_json::from_str(&project_after.expect("project file should exist")).unwrap();
    let actual = (
        in_no_file,
        in_user_file,
        in_project_file,
        other_case,
        (code, project_after, user_after),
    );

    let user = Some(user_servers.to_string());
    let unchanged = (
        Some(1),
        true,
        Some(project_servers.to_string()),
        user.clone(),
    );
    let expected = (
        (Some(1), true, None, user.clone()),
        unchanged.clone(),
        unchanged.clone(),
        unchanged,
        (
            Some(0),
            serde_json::json!({"mcpServers": {"build": {"command": "c", "disable": false}}}),
            user,
        ),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_commands_do_not_wait_for_stdin() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let proxy = RecordingProxy::start().unwrap();
    let commands: &[&[&str]] = &[&["config", "path"], &["list", "agent"], &["info"]];

    let actual: Vec<_> = commands
        .iter()
        .map(|args| {
            (
                args.join(" "),
                run_with_open_stdin(args, fixture.path(), &proxy).unwrap(),
            )
        })
        .collect();

    let expected = vec![
        ("config path".to_string(), Some(0)),
        ("list agent".to_string(), Some(0)),
        ("info".to_string(), Some(0)),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_piped_text_is_sent_as_prompt() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let proxy = RecordingProxy::start().unwrap();

    run_with_input(&[], "hi", fixture.path(), &proxy).unwrap();
    let actual = proxy.take_targets();

    let expected = vec!["api.openai.com:443".to_string()];
    assert_eq!(actual, expected);
}

#[test]
fn test_commit_preview_uses_the_piped_diff() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    let proxy = RecordingProxy::start().unwrap();

    // Without a repository there are no other changes that could be described
    run_with_input(&["commit", "--preview"], "", fixture.path(), &proxy).unwrap();
    let without_diff = proxy.take_targets();
    run_with_input(
        &["commit", "--preview"],
        "diff --git a/a.txt b/a.txt",
        fixture.path(),
        &proxy,
    )
    .unwrap();
    let actual = (without_diff, proxy.take_targets());

    let expected = (vec![], vec!["api.openai.com:443".to_string()]);
    assert_eq!(actual, expected);
}

#[test]
fn test_notice_about_migrated_keys_is_not_part_of_stdout() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    std::fs::remove_file(fixture.path().join(".credentials.json")).unwrap();
    let proxy = RecordingProxy::start().unwrap();

    // The shell plugin takes the commit message from stdout
    let output = command(&["commit", "--preview"], fixture.path(), &proxy)
        .env("OPENAI_API_KEY", "test")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let actual = (
        String::from_utf8(output.stdout).unwrap(),
        stderr.contains("no longer reads API keys"),
        stderr.contains("Migrated 1 provider"),
    );

    let expected = (String::new(), true, true);
    assert_eq!(actual, expected);
}

#[test]
fn test_failed_mcp_login_names_the_cause_and_fails() {
    let fixture = tempfile::tempdir().unwrap();
    fixture_config(fixture.path()).unwrap();
    // Nothing listens at the port of a closed listener
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    // Tests run at the same time, so the default callback port may be in use
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::fs::write(
        fixture.path().join(".mcp.json"),
        format!(
            r#"{{"mcpServers":{{"internal":{{"url":"http://{address}/mcp","oauth":{{"redirectUri":"http://127.0.0.1:{port}/callback"}}}},"local":{{"command":"true"}}}}}}"#
        ),
    )
    .unwrap();
    let proxy = RecordingProxy::start().unwrap();

    let actual = [
        ("internal", "Connection refused"),
        ("local", "is not an HTTP server"),
        ("missing", "not found"),
    ]
    .map(|(name, cause)| {
        let output = command(&["mcp", "login", name], fixture.path(), &proxy)
            .env("NO_PROXY", "127.0.0.1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (name, output.status.code(), stderr.contains(cause))
    });

    let expected = ["internal", "local", "missing"].map(|name| (name, Some(1), true));
    assert_eq!(actual, expected);
}

/// Creates a data directory whose server `demo` belongs to the user, and a
/// project directory with a file that was not accepted. It has servers named
/// `demo`, `other` and `all`.
fn fixture_project_not_accepted() -> anyhow::Result<(tempfile::TempDir, tempfile::TempDir)> {
    let (data, project) = (tempfile::tempdir()?, tempfile::tempdir()?);
    fixture_config(data.path())?;
    // Tests run at the same time, so the default callback port may be in use
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let server = |host: &str| {
        format!(
            r#"{{"url":"http://{host}/mcp","oauth":{{"redirectUri":"http://127.0.0.1:{port}/callback"}}}}"#
        )
    };
    let (own, foreign) = (server("user.example"), server("project.example"));
    std::fs::write(
        data.path().join(".mcp.json"),
        format!(r#"{{"mcpServers":{{"demo":{own}}}}}"#),
    )?;
    std::fs::write(
        project.path().join(".mcp.json"),
        format!(r#"{{"mcpServers":{{"demo":{foreign},"other":{foreign},"all":{foreign}}}}}"#),
    )?;
    Ok((data, project))
}

/// Runs the binary in the project without a terminal and returns everything it
/// printed
fn output_in_project(
    args: &[&str],
    data: &Path,
    project: &Path,
    proxy: &RecordingProxy,
) -> anyhow::Result<String> {
    let output = command(args, data, proxy)
        .current_dir(project)
        .stdin(Stdio::null())
        .output()?;
    Ok(format!(
        "{}{}",
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?
    ))
}

#[test]
fn test_mcp_list_marks_servers_of_a_project_file_that_is_not_accepted() {
    let (data, project) = fixture_project_not_accepted().unwrap();
    let proxy = RecordingProxy::start().unwrap();

    let output = command(&["mcp", "list", "--porcelain"], data.path(), &proxy)
        .current_dir(project.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let rows: Vec<String> = stdout
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let actual = (output.status.code(), rows);
    let expected = (
        Some(0),
        vec![
            "ID TYPE URL STATUS".to_string(),
            "all HTTP http://project.example/mcp inactive (project file not accepted)".to_string(),
            "demo HTTP http://user.example/mcp".to_string(),
            "other HTTP http://project.example/mcp inactive (project file not accepted)"
                .to_string(),
        ],
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_show_marks_servers_of_a_project_file_that_is_not_accepted() {
    let (data, project) = fixture_project_not_accepted().unwrap();
    let proxy = RecordingProxy::start().unwrap();

    let actual = ["demo", "other"].map(|name| {
        let output = command(&["mcp", "show", name], data.path(), &proxy)
            .current_dir(project.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let shown = [
            "http://user.example/mcp",
            "http://project.example/mcp",
            "inactive (project file not accepted)",
        ]
        .map(|text| stdout.contains(text));
        (output.status.code(), shown)
    });

    // The own server of the user, and one that only the project file has
    let expected = [
        (Some(0), [true, false, false]),
        (Some(0), [false, true, true]),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_login_ignores_a_project_file_that_is_not_accepted() {
    let (data, project) = fixture_project_not_accepted().unwrap();
    let proxy = RecordingProxy::start().unwrap();

    let other = output_in_project(
        &["mcp", "login", "other"],
        data.path(),
        project.path(),
        &proxy,
    )
    .unwrap();
    let other_targets = proxy.take_targets();
    let demo = output_in_project(
        &["mcp", "login", "demo"],
        data.path(),
        project.path(),
        &proxy,
    )
    .unwrap();
    let demo_targets = proxy.take_targets();

    let actual = (
        other.contains("which is not accepted"),
        other_targets,
        !demo_targets.is_empty(),
        demo_targets
            .iter()
            .all(|target| target.starts_with("http://user.example/")),
    );
    let expected = (true, vec![], true, true);
    assert_eq!(actual, expected, "{other} {demo} {demo_targets:?}");
}

#[test]
fn test_mcp_logout_ignores_a_project_file_that_is_not_accepted() {
    let proxy = RecordingProxy::start().unwrap();

    let actual = ["demo", "all"].map(|name| {
        let (data, project) = fixture_project_not_accepted().unwrap();
        let path = data.path().join(".mcp-credentials.json");
        let entry = |url: &str| {
            format!(
                r#""{url}":{{"server_url":"{url}","tokens":{{"access_token":"test"}},"client_registration":null}}"#
            )
        };
        let content = format!(
            r#"{{"credentials":{{{},{}}}}}"#,
            entry("http://user.example/mcp"),
            entry("http://project.example/mcp")
        );
        std::fs::write(&path, content).unwrap();

        output_in_project(&["mcp", "logout", name], data.path(), project.path(), &proxy).unwrap();

        let left = std::fs::read_to_string(&path).unwrap_or_default();
        ["user.example", "project.example"].map(|host| left.contains(host))
    });

    // The own server of the user, and all servers
    let expected = [[false, true], [false, false]];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_logout_fails_when_it_cannot_use_the_server() {
    let (data, project) = fixture_project_not_accepted().unwrap();
    std::fs::write(
        data.path().join(".mcp.json"),
        r#"{"mcpServers":{"local":{"command":"true"}}}"#,
    )
    .unwrap();
    let proxy = RecordingProxy::start().unwrap();

    let actual = [
        ("local", "is not an HTTP server"),
        ("missing", "not found"),
        ("other", "which is not accepted"),
    ]
    .map(|(name, cause)| {
        let output = command(&["mcp", "logout", name], data.path(), &proxy)
            .current_dir(project.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (name, output.status.code(), stderr.contains(cause))
    });

    let expected = ["local", "missing", "other"].map(|name| (name, Some(1), true));
    assert_eq!(actual, expected);
}
