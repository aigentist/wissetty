//! Tests of the plugin with ble.sh.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use pretty_assertions::assert_eq;

use crate::terminal::{Session, Terminal, bash, is_supported, long_text, paste, placeholder};

/// Printed once for each prompt, when ble.sh has nothing left to do. Keys that
/// are sent earlier count as pasted text.
const MARK: &str = "\x1b]9;prompt\x07";
const PRINT_MARK: &str = r#"
print_mark() { mark_waits=; printf '\e]9;prompt\a' >/dev/tty; }
request_mark() { [[ ${mark_waits-} ]] || { mark_waits=1; ble/util/idle.push print_mark; }; }
PROMPT_COMMAND=request_mark
"#;

/// Order in which the plugin and ble.sh are loaded
#[derive(Clone, Copy)]
enum Order {
    /// ble.sh, then the plugin
    First,
    /// The plugin, then ble.sh
    Last,
    /// ble.sh without attaching, the plugin, then `ble-attach`
    AttachLater,
}

/// Returns a session with ble.sh, or nothing when none was given
fn session(order: Order, before: &str) -> Option<Session> {
    let path = std::env::var("WISSETTY_TEST_BLESH").ok()?;
    if !is_supported() {
        return None;
    }
    let copy = format!("cp -pR '{}' \"$HOME/.cache\"", cache(&path));
    let before = format!("{copy}{PRINT_MARK}{before}");
    let session = Session::default()
        .file(
            "out-list",
            "COMMAND TYPE DESCRIPTION\nsage AGENT Research\n",
        )
        .file("out-conversation", "c1");
    Some(match order {
        Order::First => session.before(format!("{before}\nsource '{path}'")),
        Order::Last => session.before(before).after(format!("source '{path}'")),
        Order::AttachLater => session
            .before(format!("{before}\nsource '{path}' --attach=none"))
            .after("ble-attach"),
    })
}

/// Returns the cache directory of a ble.sh file. Its first start stores key
/// tables there, which takes seconds. Versions of ble.sh and Bash do not share
/// it, because they would use each other's tables.
///
/// Every session needs its own copy. Later sessions still write tables, and
/// older versions of ble.sh do not write them atomically, so a session that
/// shares the directory can read half a table and ignore all keys.
fn cache(path: &str) -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| {
        let name = format!("blesh-{}{}", bash().1, path.replace('/', "-"));
        let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&cache).unwrap();
        let cache = cache.display().to_string();
        start(
            Session::default()
                .before(format!("{PRINT_MARK}source '{path}'"))
                .env(vec![("XDG_CACHE_HOME", cache.clone())]),
        );
        cache
    })
}

fn start(session: Session) -> Terminal {
    let mut terminal = session.spawn().unwrap();
    terminal.wait_for(MARK);
    terminal
}

/// Submits a line and returns the output until the next prompt
fn run(terminal: &mut Terminal, line: &str) -> String {
    terminal.send(line);
    // Keys that arrive together count as pasted text
    std::thread::sleep(Duration::from_millis(200));
    terminal.send("\r");
    terminal.wait_for(MARK)
}

/// Returns the value of an expansion in the shell
fn value(terminal: &mut Terminal, expansion: &str) -> String {
    run(terminal, &format!(" printf %s \"{expansion}\" >value"));
    std::fs::read_to_string(terminal.home().join("value")).unwrap()
}

fn arguments(terminal: &Terminal, start: &str) -> Vec<String> {
    terminal
        .calls()
        .into_iter()
        .map(|call| call.args.join(" "))
        .filter(|args| args.starts_with(start))
        .collect()
}

#[test]
fn test_every_load_order() {
    for order in [Order::First, Order::Last, Order::AttachLater] {
        let Some(fixture) = session(order, "") else {
            return;
        };
        let mut fixture = start(fixture.theme(true).file("rprompt", "STATUS"));
        run(&mut fixture, "(exit 3)");
        run(&mut fixture, ": it's $HOME !! ąę");
        run(&mut fixture, ":. more");
        let actual = (
            fixture.prompts(),
            arguments(&fixture, "--agent wissetty -p more"),
            value(&mut fixture, "$?"),
            value(&mut fixture, "$_WISSETTY_BLESH_STATE"),
            value(&mut fixture, "${#_WISSETTY_REPLACED_KEYS[@]}"),
            value(&mut fixture, "${PROMPT_COMMAND[*]}").contains("_wissetty"),
            value(&mut fixture, "$PS1"),
        );
        let expected = (
            vec!["it's $HOME !! ąę".to_string(), "more".to_string()],
            vec!["--agent wissetty -p more --cid c1 --follow-up".to_string()],
            "3".to_string(),
            "active".to_string(),
            "0".to_string(),
            false,
            "READY> ".to_string(),
        );
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_old_version_prints_one_message() {
    let Some(fixture) = session(Order::Last, "") else {
        return;
    };
    let mut fixture = fixture
        .before("PROMPT_COMMAND='printf \"\\e]9;prompt\\a\"'")
        .after("BLE_VERSION=0.3.4\nfor name in \"${BLE_ONLOAD[@]}\"; do $name; $name; done")
        .spawn()
        .unwrap();
    let start = fixture.wait_for(MARK);
    let actual = (
        start.matches("ble.sh 0.4 or later is required").count(),
        run(&mut fixture, "echo $((40 + 2))").contains("42\r"),
        value(
            &mut fixture,
            "${#_WISSETTY_REPLACED_KEYS[@]} ${PROMPT_COMMAND[*]}",
        ),
    );
    let expected = (1, true, "0 printf \"\\e]9;prompt\\a\"".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_vi_mode_and_ctrl_j() {
    let Some(fixture) = session(Order::First, "set -o vi") else {
        return;
    };
    let mut fixture = start(fixture);
    run(&mut fixture, ": it's from insert mode");
    fixture.send(": it's from command mode\x1b");
    std::thread::sleep(Duration::from_millis(700));
    run(&mut fixture, "");
    fixture.send(": it's from Ctrl+J");
    std::thread::sleep(Duration::from_millis(200));
    fixture.send("\n");
    fixture.wait_for(MARK);
    let actual = fixture.prompts();
    let expected = vec![
        "it's from insert mode",
        "it's from command mode",
        "it's from Ctrl+J",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_history_and_context() {
    let before = "HISTCONTROL=ignoreboth; HISTIGNORE='secret*'";
    let Some(fixture) = session(Order::First, before) else {
        return;
    };
    let mut fixture = start(fixture);
    run(&mut fixture, "(exit 4)");
    run(&mut fixture, " (exit 5)");
    run(&mut fixture, "secret-command");
    run(&mut fixture, "for i in 1; do false; done");
    run(&mut fixture, ": explain");
    let history = value(&mut fixture, "$(history 1)");
    let actual = (
        fixture.calls().pop().unwrap().context,
        history.trim_start().split_once("  ").unwrap().1.to_string(),
    );
    let expected = (
        vec![
            ("(exit 4)".to_string(), "4".to_string()),
            ("for i in 1; do false; done".to_string(), "1".to_string()),
        ],
        ": explain".to_string(),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_question_and_interrupt() {
    let Some(fixture) = session(Order::First, "") else {
        return;
    };
    let mut fixture = start(fixture.file("ask", ""));
    fixture.send(": first");
    std::thread::sleep(Duration::from_millis(200));
    fixture.send("\r");
    fixture.wait_for("question? ");
    fixture.send("yes\r");
    let answer = fixture.wait_for(MARK);
    std::fs::rename(fixture.home().join("ask"), fixture.home().join("wait")).unwrap();
    fixture.send(": second");
    std::thread::sleep(Duration::from_millis(200));
    fixture.send("\r");
    fixture.wait_for("waiting");
    fixture.send("\x03");
    fixture.wait_for(MARK);
    run(&mut fixture, "echo next");
    let actual = (answer.contains("answer=yes"), fixture.prompts());
    let expected = (true, vec!["first".to_string(), "second".to_string()]);
    assert_eq!(actual, expected);
}

#[test]
fn test_suggestion_and_editor() {
    let Some(fixture) = session(
        Order::First,
        "WISSETTY_EDITOR=\"sh -c 'printf edited >\\$0'\"",
    ) else {
        return;
    };
    let mut fixture = start(fixture.file("out-suggest", "echo $((40 + 2)) ąę"));
    run(&mut fixture, ":suggest something");
    let output = run(&mut fixture, " end");
    fixture.send(": some text ");
    std::thread::sleep(Duration::from_millis(200));
    fixture.send("\x18\x05");
    fixture.wait_for(MARK);
    run(&mut fixture, "");
    let actual = (output.contains("42 ąę end"), fixture.prompts());
    let expected = (true, vec!["edited".to_string()]);
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_keys() {
    // A single Escape is recognised after half a second.
    // In the Emacs mode, and in the insert and command modes of Vi
    for (mode, escape) in [
        ("set -o emacs", ""),
        ("set -o vi", ""),
        ("set -o vi", "\x1b"),
    ] {
        let Some(fixture) = session(
            Order::First,
            &format!("{mode}\nWISSETTY_EDITOR=\"sh -c 'printf edited >>\\$0'\""),
        ) else {
            return;
        };
        let mut fixture = start(fixture);
        fixture.send(&format!("prefixed text{escape}"));
        std::thread::sleep(Duration::from_millis(700));
        fixture.send("\x1b:");
        std::thread::sleep(Duration::from_millis(200));
        run(&mut fixture, "");
        fixture.send(&format!(":sage text{escape}"));
        std::thread::sleep(Duration::from_millis(700));
        fixture.send("\x1be");
        fixture.wait_for(MARK);
        run(&mut fixture, "");
        let actual = (mode, escape, fixture.prompts());
        let expected = (
            mode,
            escape,
            vec!["prefixed text".to_string(), "text\nedited".to_string()],
        );
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_alt_v_attaches_the_image_at_the_cursor() {
    for mode in ["set -o emacs", "set -o vi"] {
        let Some(fixture) = session(Order::First, mode) else {
            return;
        };
        let mut fixture = start(fixture);
        let path = fixture.home().join("out-paste-image");
        std::fs::write(&path, "There is no image.").unwrap();
        fixture.send(": see ą end\x1b[D\x1b[D\x1b[D\x1b[D");
        std::thread::sleep(Duration::from_millis(700));
        fixture.send("\x1bv");
        fixture.wait_for("There is no image.");
        std::thread::sleep(Duration::from_millis(700));
        std::fs::write(&path, "@[/tmp/ą b.png]").unwrap();
        fixture.send("\x1bv");
        fixture.wait_for("b.png]");
        std::thread::sleep(Duration::from_millis(700));
        run(&mut fixture, "");
        let actual = (mode, fixture.prompts());
        let expected = (mode, vec!["see ą@[/tmp/ą b.png] end".to_string()]);
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_user_bindings_of_alt_keys_are_kept() {
    let Some(fixture) = session(Order::First, "") else {
        return;
    };
    let mut fixture = start(fixture.after("ble-bind -m emacs -s M-: 'echo mine-colon'"));
    fixture.send("\x1b:");
    std::thread::sleep(Duration::from_millis(200));
    let output = run(&mut fixture, "");
    let actual = output.contains("mine-colon");
    let expected = true;
    assert_eq!(actual, expected);
}

#[test]
fn test_tab_and_paste() {
    for mode in ["set -o emacs", "set -o vi"] {
        let Some(fixture) = session(Order::First, mode) else {
            return;
        };
        let mut fixture = start(
            fixture
                .file("out-select-command", "sage\n")
                .file("out-select-file", "src/ą b.rs\n")
                .file("only-one", ""),
        );
        let path = fixture.home().join("only-one").display().to_string();
        fixture.send(":sa\t");
        std::thread::sleep(Duration::from_millis(500));
        fixture.send("ąę @src\t");
        std::thread::sleep(Duration::from_millis(500));
        fixture.send(&format!(" \x1b[200~{path}\x1b[201~"));
        std::thread::sleep(Duration::from_millis(500));
        run(&mut fixture, "");
        fixture.send("echo >completed onl\t");
        std::thread::sleep(Duration::from_millis(1000));
        run(&mut fixture, "");
        fixture.send(&format!("echo >pasted \x1b[200~{path}\x1b[201~"));
        std::thread::sleep(Duration::from_millis(500));
        run(&mut fixture, "");
        let read = |name| std::fs::read_to_string(fixture.home().join(name)).unwrap();
        let actual = (
            arguments(&fixture, "select"),
            fixture.prompts(),
            read("completed"),
            read("pasted"),
        );
        let expected = (
            vec![
                "select command --query sa".to_string(),
                "select file --query src".to_string(),
            ],
            vec![format!("ąę @[src/ą b.rs] @[{path}]")],
            "only-one\n".to_string(),
            format!("{path}\n"),
        );
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_status_is_on_the_right() {
    let Some(fixture) = session(Order::First, "") else {
        return;
    };
    let mut fixture = fixture
        .theme(true)
        .file(
            "rprompt",
            " \x01\x1b[1m\x02MUSE $(touch hacked)\x01\x1b[0m\x02",
        )
        .spawn()
        .unwrap();
    fixture.wait_for("MUSE $(touch hacked)");
    fixture.wait_for(MARK);
    let actual = (
        value(&mut fixture, "$bleopt_prompt_rps1"),
        fixture.home().join("hacked").exists(),
    );
    let expected = ("${_WISSETTY_STATUS-}".to_string(), false);
    assert_eq!(actual, expected);
}

#[test]
fn test_layout_off_keeps_the_right_prompt() {
    let before = "WISSETTY_PROMPT_LAYOUT=off";
    let Some(fixture) = session(Order::First, before) else {
        return;
    };
    let mut fixture = start(
        fixture
            .theme(true)
            .after("bleopt prompt_rps1='<$(wissetty_prompt_info)>'")
            .file(
                "rprompt",
                " \x01\x1b[1m\x02MUSE $(touch hacked)\x01\x1b[0m\x02",
            ),
    );
    let output = run(&mut fixture, "true");
    let actual = (
        output.contains("MUSE $(touch hacked)"),
        value(&mut fixture, "$bleopt_prompt_rps1"),
        fixture.home().join("hacked").exists(),
    );
    let expected = (true, "<$(wissetty_prompt_info)>".to_string(), false);
    assert_eq!(actual, expected, "{output:?}");
}

#[test]
fn test_long_paste_and_its_history() {
    let Some(fixture) = session(Order::First, "HISTCONTROL=ignorespace") else {
        return;
    };
    let mut fixture = start(fixture.file(".bash_history", "old\n"));
    let text = long_text("a ␤ b");
    fixture.send(&format!(":sage{}", paste(&text)));
    // ble.sh colours the brackets
    fixture.wait_for(placeholder(1).trim_matches(['[', ']']));
    run(&mut fixture, " end");
    run(&mut fixture, " history -a; exec \"$BASH\" -i");
    fixture.send("\x1b[A");
    fixture.wait_for("end");
    run(&mut fixture, "");
    let actual = fixture.prompts();
    let expected = vec![format!("{text} end"); 2];
    assert_eq!(actual, expected);
}
