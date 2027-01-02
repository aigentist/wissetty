//! Tests of the plugin with Readline.

use pretty_assertions::assert_eq;

use crate::terminal::{
    PROMPT, STATUS_ANSWER, Session, Terminal, bash, is_supported, long_text, paste, placeholder,
    split_prompt,
};

const COMMANDS: &str = "COMMAND TYPE DESCRIPTION\nsage AGENT Research\nmuse AGENT Plans\nwissetty AGENT Code\nreview CUSTOM Review\n";

/// The list while the experiment with the MCP commands is on
const MCP_COMMANDS: &str = "COMMAND TYPE DESCRIPTION\nmcp COMMAND a\nmcp-show COMMAND b\nmcp-login COMMAND c\nmcp-logout COMMAND d\nmcp-reload COMMAND e\nmcp-edit COMMAND f\nmcp-toggle COMMAND g\n";

fn session() -> Session {
    Session::default()
        .file("out-list", COMMANDS)
        .file("out-conversation", "c1")
}

/// Sign that the theme writes into PS1
fn sign() -> &'static str {
    if split_prompt() == "# " {
        "\\$ "
    } else {
        split_prompt()
    }
}

fn pairs(context: &[(&str, &str)]) -> Vec<(String, String)> {
    context
        .iter()
        .map(|(command, code)| (command.to_string(), code.to_string()))
        .collect()
}

#[test]
fn test_old_version_prints_one_message() {
    if is_supported() {
        return;
    }
    let mut fixture = Session::default().spawn().unwrap();
    let start = fixture.wait_for(PROMPT);
    fixture.send("echo $((40 + 2))\r");
    let actual = (
        start.matches("needs Bash 4.4 or later").count(),
        fixture.wait_for(PROMPT).contains("\n42\r"),
    );
    let expected = (1, true);
    assert_eq!(actual, expected);
}

#[test]
fn test_prompt_arrives_unchanged_with_every_submit_key() {
    if !is_supported() {
        return;
    }
    let text = r#"it's "a" $HOME $(touch hacked) `touch hacked` > out | b; c & !! !x * ? [a] \n {1,2} ~ ąę 🦀 #"#;
    let mut fixture = session().start().unwrap();
    // Enter, Ctrl+J and Ctrl+O
    for key in ["\r", "\n", "\x0f"] {
        fixture.send(&format!(": {text}{key}"));
        fixture.wait_for_prompt();
    }
    let actual = (
        fixture.prompts(),
        fixture.home().join("hacked").exists() || fixture.home().join("out").exists(),
    );
    let expected = (vec![text.to_string(); 3], false);
    assert_eq!(actual, expected);
}

#[test]
fn test_only_a_dot_and_a_space_ask_for_follow_up_prompts() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    for line in [":. a  b", ": c", ": . d", ":.e", ":.. f"] {
        fixture.run(line);
    }
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .map(|call| call.args.join(" "))
        .filter(|args| args.contains(" -p "))
        .collect();
    let expected = vec![
        "--agent wissetty -p a  b --cid c1 --follow-up",
        "--agent wissetty -p c --cid c1",
        "--agent wissetty -p . d --cid c1",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_vi_mode() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().before("set -o vi").start().unwrap();
    fixture.run(": from insert mode");
    fixture.send(": from command mode\x1b");
    // Readline waits for the rest of a key sequence after Escape
    std::thread::sleep(std::time::Duration::from_millis(700));
    fixture.run("");
    let actual = fixture.prompts();
    let expected = vec!["from insert mode", "from command mode"];
    assert_eq!(actual, expected);
}

#[test]
fn test_line_is_shown_again_and_kept_in_history() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("PS1='top\\n[$?] READY> '")
        .start()
        .unwrap();
    fixture.run("(exit 3)");
    let output = fixture.run(": hello");
    let history = fixture.value("$(history 2 | head -n 1)");
    let actual = (
        output.contains("\x1b[1A\r\x1b[J[3] READY> : hello\r\n"),
        history.trim_start().split_once("  ").unwrap().1.to_string(),
    );
    let expected = (true, ": hello".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_ordinary_lines_go_to_bash() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    let output = fixture.run("echo $((40 + 2))");
    // Not a command: no space or name after the colon
    fixture.run(":");
    fixture.run(":> made");
    let actual = (
        output.contains("\n42\r"),
        fixture.home().join("made").exists(),
        fixture.calls(),
    );
    let expected = (true, true, vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_continuation_lines_and_read_get_lines_with_a_colon() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    fixture.send("for i in 1; do\r: inside loop\recho loop-$((i + 1))\rdone\r");
    fixture.wait_for("loop-2");
    fixture.wait_for_prompt();
    fixture.send("read -e answer\r");
    fixture.wait_for("\x1b[?2004h");
    fixture.send(": typed\r");
    fixture.wait_for_prompt();
    let actual = (fixture.value("$answer"), fixture.calls());
    let expected = (": typed".to_string(), vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_status_reaches_hooks_and_next_command() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("PROMPT_COMMAND='seen=$?; (exit $seen)'")
        .start()
        .unwrap();
    fixture.run("(exit 7)");
    let actual = fixture.value("$? $seen");
    let expected = "7 7";
    assert_eq!(actual, expected);
}

#[test]
fn test_prompt_command_keeps_its_entries() {
    if bash().1 < 501 {
        return;
    }
    let mut fixture = session()
        .before("PROMPT_COMMAND=('one=1' 'two=2')")
        .start()
        .unwrap();
    let actual = fixture.value("$one$two ${PROMPT_COMMAND[*]}");
    let expected = "12 _wissetty_prompt_first one=1 two=2 _wissetty_prompt_last";
    assert_eq!(actual, expected);
}

#[test]
fn test_loading_again_restores_hooks_once() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("PROMPT_COMMAND='user=1'; alias local='echo broken' printf='echo broken'")
        .after("eval \"$(wissetty bash plugin)\"")
        .start()
        .unwrap();
    fixture.run("unalias printf; . ~/.bashrc; unalias printf");
    fixture.run(": again");
    let actual = (fixture.value("$PROMPT_COMMAND"), fixture.prompts());
    let expected = (
        "_wissetty_prompt_first\nuser=1\n_wissetty_prompt_last".to_string(),
        vec!["again".to_string()],
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_theme_that_rebuilds_the_prompt() {
    if !is_supported() {
        return;
    }
    // Starship puts its functions around the existing hooks and builds PS1 in
    // the last one
    let theme = "theme_pre() { theme_status=$?; }
        theme_post() { PS1='READY> '; return $theme_status; }
        PROMPT_COMMAND=\"theme_pre
        ${PROMPT_COMMAND-:}

        theme_post\"";
    let session = || {
        session()
            .theme(true)
            .prompt(split_prompt())
            .file("rprompt", " status")
            .file("out-suggest", "echo $((40 + 2))")
    };
    let sessions = [session().before(theme), session().after(theme)];
    let actual = sessions.map(|session| {
        let mut fixture = session.spawn().unwrap();
        // A theme that was loaded last owns the first prompts, until the hook
        // of the plugin has moved behind it
        for _ in 0..2 {
            fixture.wait_for("\x1b[?2004h");
            fixture.send("true\r");
        }
        fixture.wait_for_prompt();
        fixture.run(":suggest something");
        fixture.wait_for("echo $((40 + 2))");
        let output = fixture.run("");
        let status = fixture.value("$PS1");
        fixture.run("(exit 5)");
        (output.contains("\n42\r"), status, fixture.value("$?"))
    });
    let expected = [(); 2].map(|_| {
        (
            true,
            format!("${{_WISSETTY_STATUS-}}READY\\n{}", sign()),
            "5".to_string(),
        )
    });
    assert_eq!(actual, expected);
}

#[test]
fn test_bash_preexec_keeps_its_hooks() {
    if !is_supported() {
        return;
    }
    // bash-preexec puts its two functions around all others at every prompt
    // and runs its hooks from a DEBUG trap
    let preexec = "wrap() {
            local hooks=\"${PROMPT_COMMAND[*]-:}\"
            hooks=\"${hooks/#wrap$'\\n'/}\"
            hooks=\"${hooks/%$'\\n'wrap_end/}\"
            unset PROMPT_COMMAND
            PROMPT_COMMAND=\"wrap\"$'\\n'\"$hooks\"$'\\n'\"wrap_end\"
        }
        wrap_end() { :; }
        trap 'last=$BASH_COMMAND' DEBUG
        wrap";
    let sessions = [session().before(preexec), session().after(preexec)];
    let actual = sessions.map(|session| {
        let mut fixture = session.start().unwrap();
        fixture.run(": one");
        fixture.run("PS1='READY> '");
        fixture.run(": two");
        let hooks = fixture.value("${PROMPT_COMMAND[*]}");
        (
            fixture.prompts(),
            fixture.context(),
            hooks.matches("_wissetty_prompt_").count(),
        )
    });
    let expected = [(); 2].map(|_| {
        (
            vec!["one".to_string(), "two".to_string()],
            pairs(&[("PS1='READY> '", "0")]),
            2,
        )
    });
    assert_eq!(actual, expected);
}

#[test]
fn test_debug_trap_and_ps0_are_kept() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("PS0='ps0-text\\n'; trap 'traps=$((traps + 1))' DEBUG")
        .env(vec![("WISSETTY_TERM_OSC133", "on".to_string())])
        .start()
        .unwrap();
    // Bash itself prints a second carriage return for a line break in PS0
    let output = fixture.run("true").replace("\r\r\n", "\r\n");
    let actual = (
        output.contains("ps0-text\r\n\x1b]133;B\x07\x1b]133;C\x07"),
        output.contains("\x1b]133;D;0\x07"),
        fixture.value("$((traps > 0))"),
    );
    let expected = (true, true, "1".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_question_of_the_binary_can_be_answered() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().file("ask", "").start().unwrap();
    fixture.send(": hi\r");
    fixture.wait_for("question? ");
    fixture.send("yes\r");
    let actual = fixture.wait_for_prompt().contains("answer=yes");
    let expected = true;
    assert_eq!(actual, expected);
}

#[test]
fn test_interrupted_action_does_not_start_again() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().file("wait", "").start().unwrap();
    fixture.send(": hi\r");
    fixture.wait_for("waiting");
    fixture.send("\x03");
    fixture.wait_for_prompt();
    fixture.run("");
    fixture.run("true");
    let actual = fixture.prompts();
    let expected = vec!["hi"];
    assert_eq!(actual, expected);
}

#[test]
fn test_agents_models_and_custom_commands() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-select-model", "gpt-x\nopenai\n")
        .start()
        .unwrap();
    fixture.run(":ask");
    fixture.run(": first");
    fixture.run(":plan second");
    fixture.run(":model");
    fixture.run(":review it now");
    fixture.run(":new third");
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .filter(|call| call.args[0] == "--agent")
        .map(|call| (call.args.join(" "), call.session.join(" ")))
        .collect();
    let expected = [
        ("--agent sage -p first --cid c1", "  "),
        ("--agent muse -p second --cid c1", "  "),
        (
            "--agent muse cmd execute --cid c1 -- review it now",
            "gpt-x openai ",
        ),
        ("--agent wissetty -p third --cid c1", "gpt-x openai "),
    ]
    .map(|(args, session)| (args.to_string(), session.to_string()))
    .to_vec();
    assert_eq!(actual, expected);
}

/// Runs `:copy` with clipboard programs that work.
///
/// Returns the output and what the clipboard program received.
fn copy(ssh: &str) -> (String, String) {
    let programs = r#"for name in pbcopy xclip xsel; do
    printf '#!/bin/sh\ncat >"$HOME/native"\n' >"$HOME/bin/$name"
    chmod +x "$HOME/bin/$name"
done"#;
    let mut fixture = session()
        .file("out-conversation", "- a\\nb ż\nend")
        .before(programs)
        .after("_WISSETTY_CONVERSATION_ID=c1")
        .env(vec![("SSH_CONNECTION", ssh.to_string())])
        .start()
        .unwrap();
    let output = fixture.run(":copy");
    let native = std::fs::read_to_string(fixture.home().join("native")).unwrap();
    (output, native)
}

#[test]
fn test_copy_over_ssh_sends_the_text_to_the_terminal() {
    if !is_supported() {
        return;
    }
    let (output, native) = copy("10.0.0.1 1 10.0.0.2 22");
    let actual = (
        output.matches("\x1b]52;c;LSBhXG5iIMW8CmVuZA==\x07").count(),
        output.matches("\x1b]52;").count(),
        output.contains("Sent to the terminal with OSC 52"),
        output.contains("Copied"),
        native.as_str(),
    );
    let expected = (1, 1, true, false, "- a\\nb ż\nend");
    assert_eq!(actual, expected);
}

#[test]
fn test_local_copy_sends_nothing_to_the_terminal() {
    if !is_supported() {
        return;
    }
    let (output, native) = copy("");
    let actual = (
        output.contains("\x1b]52;"),
        output.contains("Copied to clipboard"),
        native.as_str(),
    );
    let expected = (false, true, "- a\\nb ż\nend");
    assert_eq!(actual, expected);
}

/// Returns the arguments of every `conversation <action>` call.
fn conversation_calls(fixture: &Terminal, action: &str) -> Vec<String> {
    let prefix = format!("--agent wissetty conversation {action} ");
    fixture
        .calls()
        .iter()
        .filter_map(|call| call.args.join(" ").strip_prefix(&prefix).map(String::from))
        .collect()
}

/// Runs a delete command while `c1` is active and answers the question.
///
/// Returns the IDs to delete and the active conversation afterwards.
fn delete_active(fixture: Session, command: &str, answer: &str) -> (Vec<String>, String) {
    let mut fixture = fixture.start().unwrap();
    fixture.run(": first");
    fixture.send(&format!("{command}\r"));
    fixture.wait_for("[y/N] ");
    fixture.send(answer);
    fixture.wait_for_prompt();
    let deleted = conversation_calls(&fixture, "delete");
    (deleted, fixture.value("$_WISSETTY_CONVERSATION_ID"))
}

#[test]
fn test_delete_forgets_only_a_deleted_conversation() {
    if !is_supported() {
        return;
    }
    let picker = || session().file("out-select-conversation", "c1");
    let actual = [
        delete_active(picker(), ":conversation-delete", "y\r"),
        delete_active(session(), ":delete C1", "yes\r"),
        delete_active(session(), ":delete other", "y\r"),
        delete_active(session(), ":delete c1", "\r"),
        // Ctrl+D ends the input after a typed letter
        delete_active(session(), ":delete c1", "y\x04\x04"),
        delete_active(session().file("fail-delete", ""), ":delete c1", "y\r"),
    ];
    let expected = [
        (vec!["c1"], ""),
        (vec!["c1"], ""),
        (vec!["other"], "c1"),
        (vec![], "c1"),
        (vec![], "c1"),
        (vec!["c1"], "c1"),
    ]
    .map(|(calls, active)| {
        (
            calls.into_iter().map(str::to_string).collect::<Vec<_>>(),
            active.to_string(),
        )
    });
    assert_eq!(actual, expected);
}

#[test]
fn test_names_of_dump_make_the_same_call() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    fixture.run(": first");
    for command in [
        ":conversation-dump",
        ":dump",
        ":d",
        ":dump html",
        ":dump  --html ",
    ] {
        fixture.run(command);
    }
    let actual = conversation_calls(&fixture, "dump");
    let expected = ["c1", "c1", "c1", "c1 --html", "c1 --html"].map(String::from);
    assert_eq!(actual, expected);
}

#[test]
fn test_rename_selects_the_conversation() {
    if !is_supported() {
        return;
    }
    let id = "0198C9A2-7f5e-7c31-9d4b-2f6a1e8b3c5d";
    let mut fixture = session()
        .file("out-select-conversation", id)
        .file(
            "out-conversation-stats",
            "conversation  id     x\nconversation  title  old  $(title) *",
        )
        .start()
        .unwrap();
    let without_conversation = fixture
        .run(":rename early")
        .contains("No active conversation");
    fixture.run(": first");
    fixture.run(":rename my  title");
    fixture.run(&format!(":rn {id} other title"));
    fixture.run(&format!(":rename   {id}  spaced title "));
    let without_name = fixture.run(&format!(":rename {id}")).contains("Usage:");
    fixture.send(":conversation-rename\r");
    fixture.wait_for(&format!(":conversation-rename {id} old  $(title) *"));
    fixture.send(" and new\r");
    fixture.wait_for_prompt();
    let actual = (
        without_conversation,
        without_name,
        // Separate arguments, because the CLI takes the name as one argument
        fixture
            .calls()
            .into_iter()
            .filter(|call| call.args.iter().any(|arg| arg == "rename"))
            .map(|call| call.args[4..].to_vec())
            .collect::<Vec<_>>(),
    );
    let expected = (
        true,
        true,
        vec![
            vec!["c1".to_string(), "my  title".to_string()],
            vec![id.to_string(), "other title".to_string()],
            vec![id.to_string(), "spaced title".to_string()],
            vec![id.to_string(), "old  $(title) * and new".to_string()],
        ],
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_use_the_chosen_server() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-list", MCP_COMMANDS)
        .file("out-select-mcp", "my server")
        .start()
        .unwrap();
    for line in [
        ":mcp",
        ":mcp-show my",
        ":mcp-login",
        ":mcp-logout",
        ":mcp-reload",
        ":mcp-edit",
        ":mcp-toggle",
    ] {
        fixture.run(line);
    }
    let actual = mcp_calls(&fixture);
    let expected = [
        "mcp|list",
        "select|mcp|--query|my",
        "mcp|show|--|my server",
        "select|mcp|--remote",
        "mcp|login|--|my server",
        "select|mcp|--remote",
        "mcp|logout|--|my server",
        "mcp|reload",
        "mcp|list",
        "mcp|edit",
        "mcp|toggle",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_do_nothing_without_a_choice() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().file("out-list", MCP_COMMANDS).start().unwrap();
    for line in [":mcp-show", ":mcp-login", ":mcp-logout"] {
        fixture.run(line);
    }
    let actual = mcp_calls(&fixture);
    let expected = ["select|mcp", "select|mcp|--remote", "select|mcp|--remote"];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_do_not_exist_while_the_experiment_is_off() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-list", "COMMAND TYPE DESCRIPTION\nmcp CUSTOM Mine\n")
        .start()
        .unwrap();
    fixture.run(":mcp-show my");
    fixture.run(":mcp");
    let custom = fixture
        .calls()
        .iter()
        .filter(|call| call.args.ends_with(&["--".to_string(), "mcp".to_string()]))
        .count();
    let actual = (custom, mcp_calls(&fixture));
    let expected = (1, vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_worktree_command_passes_the_conversation() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    fixture.run(":worktree");
    fixture.run("_WISSETTY_CONVERSATION_ID=c1");
    fixture.run(":worktree");
    fixture.run(":worktree  leave ");
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .filter(|call| call.args.iter().any(|arg| arg == "worktree"))
        .map(|call| call.args[2..].join("|"))
        .collect();
    let expected = ["conversation|worktree|c1", "conversation|worktree|c1|leave"];
    assert_eq!(actual, expected);
}

#[test]
fn test_restricted_command_passes_the_state() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    fixture.run(":restricted");
    fixture.run(":restricted  off ");
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .filter(|call| call.args.iter().any(|arg| arg == "restricted"))
        .map(|call| call.args[2..].join("|"))
        .collect();
    let expected = ["restricted", "restricted|off"];
    assert_eq!(actual, expected);
}

#[test]
fn test_custom_worktree_command_keeps_its_name() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file(
            "out-list",
            "COMMAND TYPE DESCRIPTION\nworktree CUSTOM Mine\n",
        )
        .start()
        .unwrap();
    fixture.run(":worktree");
    let actual = fixture
        .calls()
        .iter()
        .filter(|call| {
            call.args
                .ends_with(&["--".to_string(), "worktree".to_string()])
        })
        .count();
    let expected = 1;
    assert_eq!(actual, expected);
}

/// Returns the calls about MCP servers without the agent, their arguments
/// separated by `|`
fn mcp_calls(fixture: &Terminal) -> Vec<String> {
    fixture
        .calls()
        .into_iter()
        .map(|call| {
            let start = if call.args[0] == "--agent" { 2 } else { 0 };
            call.args[start..].join("|")
        })
        .filter(|call| call.starts_with("mcp|") || call.starts_with("select|mcp"))
        .collect()
}

#[test]
fn test_act_is_an_alias_of_the_default_agent() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    fixture.run(":act");
    let actual = fixture.value("$_WISSETTY_ACTIVE_AGENT");
    let expected = "wissetty";
    assert_eq!(actual, expected);
}

#[test]
fn test_unknown_command_is_reported() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    let output = fixture.run(":nothing here");
    let actual = (output.contains("not found"), fixture.prompts());
    let expected = (true, vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_suggestion_is_placed_in_the_prompt_line() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-suggest", "echo $((40 + 2)) ąę")
        .start()
        .unwrap();
    fixture.run(":suggest something");
    fixture.wait_for("echo $((40 + 2)) ąę");
    // An answer that comes again changes nothing
    fixture.send(STATUS_ANSWER);
    let output = fixture.run(" end");
    let actual = (output.contains("\n42 ąę end\r"), fixture.status_requests());
    // An answer must not cause another request
    let expected = (true, 1);
    assert_eq!(actual, expected);
}

#[test]
fn test_prompt_can_be_placed_in_the_prompt_line() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'printf \"more \\$HOME\" >>\"$1\"' editor".to_string(),
        )])
        .start()
        .unwrap();
    fixture.run(":edit first");
    fixture.wait_for("more $HOME");
    fixture.run(" end");
    let actual = fixture.prompts();
    let expected = vec!["first\nmore $HOME end"];
    assert_eq!(actual, expected);
}

#[test]
fn test_late_answer_keeps_typed_text() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .answers(false)
        .file("out-suggest", "echo ")
        .start()
        .unwrap();
    fixture.run(":suggest something");
    fixture.send("typed-$((1 + 1))");
    fixture.wait_for("typed-");
    fixture.send(STATUS_ANSWER);
    let actual = fixture.run("").contains("\ntyped-2\r");
    let expected = true;
    assert_eq!(actual, expected);
}

#[test]
fn test_enter_inserts_the_text_without_an_answer() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .answers(false)
        .file("out-suggest", "echo $((40 + 2))")
        .start()
        .unwrap();
    fixture.run(":suggest something");
    fixture.send("\r");
    fixture.wait_for("echo $((40 + 2))");
    let actual = fixture.run("").contains("\n42\r");
    let expected = true;
    assert_eq!(actual, expected);
}

#[test]
fn test_editor_with_arguments_and_ctrl_x_ctrl_e() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'printf \" edited\\n\" >>\"$1\"' 'an editor'".to_string(),
        )])
        .start()
        .unwrap();
    fixture.send(": some text\x18\x05");
    fixture.wait_for_prompt();
    fixture.wait_for(" edited");
    fixture.run("");
    let actual = (
        fixture.prompts(),
        fixture
            .home()
            .join(".wissetty/WISSETTY_EDITMSG.md")
            .exists(),
    );
    let expected = (vec!["some text\n edited".to_string()], false);
    assert_eq!(actual, expected);
}

#[test]
fn test_commit_preview_quotes_the_message() {
    if !is_supported() {
        return;
    }
    for line in [":commit-preview", ":commit preview"] {
        let mut fixture = session()
            .file("out-commit", "fix: it's $(touch hacked)")
            .start()
            .unwrap();
        fixture.run(line);
        fixture.wait_for(r"git commit -m 'fix: it'\''s $(touch hacked)'");
        let actual = fixture.home().join("hacked").exists();
        let expected = false;
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_commit_preview_as_an_argument_does_not_commit() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    for line in [
        ":commit preview",
        ":commit  preview  the API",
        ":commit previews of files",
        ":commit",
    ] {
        fixture.run(line);
    }
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .filter(|call| call.args.iter().any(|arg| arg == "commit"))
        .map(|call| call.args.join(" "))
        .collect();
    let expected = [
        "commit --preview --max-diff 100000",
        "commit --preview --max-diff 100000 the API",
        "commit --max-diff 100000 previews of files",
        "commit --max-diff 100000",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_colon_puts_the_prefix_in_front() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    // The cursor moves to the end, and a second prefix is not added
    fixture.send("one two\x1bb\x1b:\x1b: three");
    fixture.run("");
    fixture.send("four\x1b;");
    fixture.run("");
    let actual = fixture.prompts();
    let expected = vec!["one two three", "four"];
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_keys_in_vi_mode() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("set -o vi")
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'printf edited >>\"$1\"' 'an editor'".to_string(),
        )])
        .start()
        .unwrap();
    // In the insert mode, and after Escape in the command mode
    for escape in ["", "\x1b"] {
        fixture.send(&format!("some text{escape}"));
        std::thread::sleep(std::time::Duration::from_millis(700));
        fixture.send("\x1b;");
        fixture.run("");
        fixture.send(&format!("more text{escape}"));
        std::thread::sleep(std::time::Duration::from_millis(700));
        fixture.send("\x1be");
        fixture.wait_for_prompt();
        fixture.wait_for("edited");
        fixture.run("");
    }
    let actual = fixture.prompts();
    let expected = vec![
        "some text",
        "more text\nedited",
        "some text",
        "more text\nedited",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_e_opens_the_editor_on_any_line() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'printf \" edited\\n\" >>\"$1\"' 'an editor'".to_string(),
        )])
        .start()
        .unwrap();
    for line in ["plain text", ":. task", ":sage question"] {
        fixture.send(&format!("{line}\x1be"));
        fixture.wait_for_prompt();
        fixture.wait_for(" edited");
        fixture.run("");
    }
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .map(|call| call.args.join(" "))
        .filter(|args| args.contains(" -p "))
        .collect();
    let expected = vec![
        "--agent wissetty -p plain text\n edited --cid c1",
        "--agent wissetty -p task\n edited --cid c1 --follow-up",
        "--agent sage -p question\n edited --cid c1",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_e_keeps_the_text_when_the_editor_fails() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .env(vec![("WISSETTY_EDITOR", "false".to_string())])
        .start()
        .unwrap();
    // The line comes back as it was, without a prefix
    fixture.send("echo $((40 + 2))\x1be");
    fixture.wait_for_prompt();
    fixture.wait_for("echo");
    let output = fixture.run("");
    let actual = (output.contains("42"), fixture.prompts());
    let expected = (true, vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_user_bindings_of_alt_keys_are_kept() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("bind '\"\\e:\": \"echo mine-colon\"'\nbind '\"\\ee\": \"echo mine-e\"'")
        .start()
        .unwrap();
    fixture.send("\x1b:");
    let colon = fixture.run("");
    fixture.send("\x1be");
    let editor = fixture.run("");
    let actual = (
        colon.contains("mine-colon"),
        editor.contains("mine-e"),
        fixture.prompts(),
    );
    let expected = (true, true, vec![]);
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_v_attaches_the_image_at_the_cursor() {
    if !is_supported() {
        return;
    }
    for mode in ["set -o emacs", "set -o vi"] {
        let mut fixture = session().before(mode).start().unwrap();
        let path = fixture.home().join("out-paste-image");
        std::fs::write(&path, "There is no image.").unwrap();
        fixture.send(": see ą end\x1b[D\x1b[D\x1b[D\x1b[D\x1bv");
        fixture.wait_for("There is no image.");
        std::fs::write(&path, "@[/tmp/ą b.png]").unwrap();
        fixture.send("\x1bv");
        fixture.wait_for("b.png]");
        // Without output, as while the experiment is off, the line stays
        std::fs::write(&path, "").unwrap();
        fixture.send("\x1bv");
        fixture.run("");
        let actual = (mode, fixture.prompts());
        let expected = (mode, vec!["see ą@[/tmp/ą b.png] end".to_string()]);
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_alt_v_of_the_user_is_kept() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("bind '\"\\ev\": \"mine\"'")
        .start()
        .unwrap();
    fixture.run(": \x1bv");
    let actual = fixture.prompts();
    let expected = vec!["mine".to_string()];
    assert_eq!(actual, expected);
}

#[test]
fn test_tab_opens_the_pickers() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-select-command", "sage\n")
        .file("out-select-file", "src/a b.rs\n")
        .start()
        .unwrap();
    fixture.send(":sa\t");
    fixture.wait_for(":sage ");
    fixture.send("read @src\t");
    fixture.wait_for("@[src/a b.rs]");
    fixture.run("");
    let actual: Vec<_> = fixture
        .calls()
        .into_iter()
        .map(|call| call.args.join(" "))
        .filter(|args| args.starts_with("select") || args.contains(" -p "))
        .collect();
    let expected = vec![
        "select command --query sa",
        "select file --query src",
        "--agent sage -p read @[src/a b.rs] --cid c1",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_tab_still_completes_and_lists() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("file-one", "")
        .file("file-two", "")
        .file("other", "")
        .start()
        .unwrap();
    fixture.send("echo oth\t");
    fixture.wait_for("other ");
    fixture.send("fil\t");
    fixture.wait_for("file-");
    fixture.send("\t\t");
    let output = fixture.wait_for("file-two");
    let actual = output.contains("file-one");
    let expected = true;
    assert_eq!(actual, expected);
}

#[test]
fn test_user_binding_of_tab_is_kept() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("bind 'TAB: menu-complete'")
        .file("out-select-command", "sage\n")
        .start()
        .unwrap();
    fixture.send(":sa\x18\t");
    fixture.wait_for(":sage ");
    fixture.run("");
    let actual = fixture.value("$(bind -q menu-complete)");
    let expected = "menu-complete can be invoked via \"\\C-i\".";
    assert_eq!(actual, expected);
}

#[test]
fn test_pasted_paths() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().file("notes.txt", "").start().unwrap();
    let path = fixture.home().join("notes.txt").display().to_string();
    fixture.send(&format!(": read \x1b[200~{path}\x1b[201~"));
    fixture.wait_for("notes.txt]");
    fixture.run("");
    fixture.send(&format!("ls \x1b[200~{path}\x1b[201~"));
    let output = fixture.run("");
    // Several lines are one prompt
    fixture.send(": \x1b[200~one ~ \rtwo\x1b[201~");
    fixture.run("");
    // A long text keeps its paths, also when a file is dropped after it
    let long = format!("{path} {}", "x".repeat(600));
    fixture.send(&format!(
        ": \x1b[200~{path}\r{path}\x1b[201~ \x1b[200~{long}\x1b[201~ \x1b[200~{path}\x1b[201~"
    ));
    fixture.wait_for("notes.txt]");
    fixture.run("");
    // A paste in the middle keeps the text after it, and one after `@[` is not
    // wrapped again
    fixture.send(&format!(
        ": read now\x1b[D\x1b[D\x1b[D\x1b[200~{path}\x1b[201~ @[\x1b[200~{path}\x1b[201~] "
    ));
    fixture.run("");
    let actual = (output.contains("@["), fixture.prompts());
    let expected = (
        false,
        vec![
            format!("read @[{path}]"),
            "one ~ \ntwo".to_string(),
            format!("{path}\n{path} {long} @[{path}]"),
            format!("read @[{path}] @[{path}] now"),
        ],
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_long_pastes() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    let (first, second) = (long_text("$HOME !! *"), long_text("two"));
    // The text ends with a line break, and the other one contains a placeholder
    let second = format!("{} {second}", placeholder(1));
    fixture.send(&format!(": see {}", paste(&format!("{first}\n"))));
    fixture.wait_for(&placeholder(1));
    fixture.send(&format!(" and {}", paste(&second)));
    fixture.wait_for(&placeholder(2));
    fixture.run(" end");
    // Without a space before the paste
    fixture.run(&format!(":sage{}", paste(&first)));
    fixture.run(&format!(":{}", paste(&first)));
    fixture.run(&format!(":.{}", paste(&first)));
    // Ten lines and other command lines stay as they are
    let short = "short\n".repeat(9) + "short";
    fixture.run(&format!(": {}", paste(&short)));
    let output = fixture.run(&format!("echo '{}'", paste(&second)));
    let actual = (fixture.prompts(), output.contains("two 11"));
    let expected = (
        vec![
            format!("see {first}\n and {second} end"),
            first.clone(),
            first.clone(),
            first,
            short,
        ],
        true,
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_changed_placeholders_are_text() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    let typed = "[Pasted text #1, 11 lines]";
    fixture.send(&format!(": a {}", paste(&long_text("one"))));
    fixture.wait_for(&placeholder(1));
    fixture.run(&format!("\x7f {typed}"));
    let actual = fixture.prompts();
    let expected = vec![format!(
        "a {} {typed}",
        placeholder(1).trim_end_matches(']')
    )];
    assert_eq!(actual, expected);
}

#[test]
fn test_history_has_the_complete_paste_in_a_new_shell() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("HISTCONTROL=ignorespace")
        .file(".bash_history", "old\n")
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'cp \"$1\" \"$HOME/edited\"; exit 1' editor".to_string(),
        )])
        .start()
        .unwrap();
    let text = long_text("a ␤ b");
    fixture.run(&format!(": see {} end", paste(&text)));
    fixture.run(" history -a; exec \"$BASH\" -i");
    // The editor fails, so the line comes back
    fixture.send("\x1b[A\x1be");
    fixture.wait_for_prompt();
    fixture.wait_for("end");
    fixture.run("");
    let entries = fixture.value("$(history | wc -l)");
    let prompt = format!("see {text} end");
    let actual = (
        fixture.prompts(),
        std::fs::read_to_string(fixture.home().join("edited")).unwrap(),
        entries.trim().to_string(),
    );
    // The recalled line is stored again
    let expected = (
        vec![prompt.clone(), prompt.clone()],
        format!("{prompt}\n"),
        "3".to_string(),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_editor_opens_the_complete_paste() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .env(vec![(
            "WISSETTY_EDITOR",
            "sh -c 'cat \"$1\" >>\"$HOME/edited\"; exit 1' editor".to_string(),
        )])
        .start()
        .unwrap();
    let text = long_text("one");
    fixture.send(&format!(": see {}", paste(&text)));
    fixture.wait_for(&placeholder(1));
    fixture.send("\x1be");
    fixture.wait_for_prompt();
    // The line comes back with the placeholder and still works
    fixture.wait_for(&placeholder(1));
    fixture.run("");
    fixture.send(&format!(":edit {}", paste(&text)));
    fixture.run("");
    let actual = (
        std::fs::read_to_string(fixture.home().join("edited")).unwrap(),
        fixture.prompts(),
    );
    let expected = (format!("see {text}\n{text}\n"), vec![format!("see {text}")]);
    assert_eq!(actual, expected);
}

#[test]
fn test_context() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("HISTCONTROL=ignoreboth; HISTIGNORE='secret*'")
        .start()
        .unwrap();
    fixture.run("(exit 4)");
    fixture.run(" (exit 5)");
    fixture.run("secret-command");
    fixture.send("for i in 1; do\rfalse\rdone\r");
    fixture.wait_for("done");
    fixture.wait_for_prompt();
    fixture.run("history -s added");
    fixture.run(": prompt");
    fixture.run("true | false");
    fixture.run(": next");
    let actual = fixture.context();
    let expected = pairs(&[
        ("(exit 4)", "4"),
        ("for i in 1; do false; done", "1"),
        ("true | false", "1"),
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn test_context_ignores_entries_of_other_sessions() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .before("PROMPT_COMMAND='history -s from another session'")
        .start()
        .unwrap();
    fixture.run("true");
    fixture.run(" unrecorded=1");
    fixture.run(": prompt");
    let actual = fixture.context();
    let expected = pairs(&[("true", "0"), (" unrecorded=1", "0")]);
    assert_eq!(actual, expected);
}

#[test]
fn test_context_with_history_settings() {
    if !is_supported() {
        return;
    }
    let settings = [
        // A full history, where the number of entries does not grow
        ("HISTSIZE=3", "true 1", "true 2"),
        ("HISTCONTROL=erasedups", "true 1", "true 2"),
        ("shopt -s lithist", "true 1", "true 2"),
        // The same command again is a new entry
        ("HISTCONTROL=", "true 1", "true 1"),
        // Entries of a file, as with `history -a; history -n`
        (
            "HISTFILE=$HOME/imported; PROMPT_COMMAND='history -a; printf \"other\\n\" >>$HISTFILE; history -n'",
            "true 1",
            "true 2",
        ),
    ];
    let actual = settings.map(|(before, first, second)| {
        let mut fixture = session()
            .before(before)
            .file("imported", "old 1\nold 2\nold 3\nold 4\n")
            .start()
            .unwrap();
        fixture.run("(exit 2)");
        fixture.run(first);
        fixture.run(second);
        fixture.run(": prompt");
        (before, fixture.context())
    });
    let expected = settings.map(|(before, first, second)| {
        (
            before,
            pairs(&[("(exit 2)", "2"), (first, "0"), (second, "0")]),
        )
    });
    assert_eq!(actual, expected);
}

#[test]
fn test_context_after_an_ignored_command() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().before("HISTCONTROL=ignoreboth").start().unwrap();
    fixture.run("true 1");
    fixture.run(" false");
    // Repeated, so not a new entry
    fixture.run("true 1");
    fixture.run("(exit 7)");
    fixture.run(": prompt");
    let actual = fixture.context();
    let expected = pairs(&[("true 1", "0"), ("(exit 7)", "7")]);
    assert_eq!(actual, expected);
}

#[test]
fn test_context_has_a_limit_and_can_be_switched_off() {
    if !is_supported() {
        return;
    }
    let contexts = ["true", "false"].map(|enabled| {
        let mut fixture = session()
            .before(format!(
                "WISSETTY_TERM={enabled} WISSETTY_TERM_MAX_COMMANDS=2"
            ))
            .start()
            .unwrap();
        for line in ["true 1", "true 2", "true 3", ": prompt"] {
            fixture.run(line);
        }
        fixture.context()
    });
    let actual = contexts;
    let expected = [pairs(&[("true 2", "0"), ("true 3", "0")]), vec![]];
    assert_eq!(actual, expected);
}

#[test]
fn test_status_is_shown_and_not_evaluated() {
    if !is_supported() {
        return;
    }
    let status = " \x01\x1b[1m\x02$(touch hacked) `touch hacked` \\w\x01\x1b[0m\x02";
    let mut fixture = session()
        .theme(true)
        .file("rprompt", status)
        .spawn()
        .unwrap();
    fixture.wait_for("\x1b[?2004h");
    // Readline versions differ in the carriage returns before a new line
    let shown = fixture.wait_for(split_prompt()).replace('\r', "");
    let actual = (shown, fixture.home().join("hacked").exists());
    let expected = (
        "\x1b[1m$(touch hacked) `touch hacked` \\w\x1b[0m\nREADY\n".to_string(),
        false,
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_theme_splits_the_prompt() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .prompt(split_prompt())
        .start()
        .unwrap();
    let prompts = [
        // Debian and Ubuntu
        r"\[\e]0;\w\a\]\[\e[32m\]\u@\h\[\e[0m\]:\w\[\e[0m\]\$ ",
        r"\w \[\e[31m\]\$\[\e[0m\] ",
        r"\nin \w > ",
        r"[\w] ",
        r"\w \# ",
        r"\$ ",
        r"\w\n\$ ",
    ];
    let actual = prompts.map(|prompt| {
        fixture.run(&format!(
            " before=$PS1; PS1='{prompt}'; _wissetty_theme_update; themed=$PS1; PS1=$before"
        ));
        fixture.value("$themed")
    });
    let expected = [
        (
            r"",
            r"\[\e]0;\w\a\]\[\e[32m\]\u@\h\[\e[0m\]:\w\[\e[0m\]\n",
            sign(),
        ),
        (r"", r"\w \[\e[31m\]\[\e[0m\]\n", sign()),
        (r"\n", r"in \w\n", sign()),
        (r"", r"[\w]\n", sign()),
        (r"", r"\w \#\n", sign()),
        (r"", r"", sign()),
        (r"", r"\w\n", r"\$ "),
    ]
    .map(|(start, body, sign)| format!("{start}${{_WISSETTY_STATUS-}}{body}{sign}"));
    assert_eq!(actual, expected);
}

#[test]
fn test_submitted_line_is_shown_after_the_split_prompt() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .prompt(split_prompt())
        .file("rprompt", " status")
        .start()
        .unwrap();
    let output = fixture.run(": hello");
    let actual = (
        output.contains(&format!("\x1b[1A\r\x1b[J{}: hello\r\n", split_prompt())),
        fixture.prompts(),
    );
    let expected = (true, vec!["hello".to_string()]);
    assert_eq!(actual, expected, "{output:?}");
}

#[test]
fn test_removed_hooks_restore_the_prompt() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .prompt(split_prompt())
        .start()
        .unwrap();
    fixture.send(" _wissetty_remove_hooks; printf %s \"$PS1\" >restored\r");
    fixture.wait_for(PROMPT);
    let actual = std::fs::read_to_string(fixture.home().join("restored")).unwrap();
    let expected = PROMPT;
    assert_eq!(actual, expected);
}

#[test]
fn test_inline_layout_keeps_one_line() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .before("WISSETTY_PROMPT_LAYOUT=inline")
        .file("rprompt", " status")
        .spawn()
        .unwrap();
    fixture.wait_for("\x1b[?2004h");
    let actual = fixture.wait_for(PROMPT);
    let expected = "status ";
    assert_eq!(actual, expected);
}

#[test]
fn test_status_in_a_prompt_of_the_user() {
    if !is_supported() {
        return;
    }
    let status = " \x01\x1b[1m\x02$(touch hacked) `touch hacked` \\w\x01\x1b[0m\x02";
    let mut fixture = session()
        .before("PS1='$(wissetty_prompt_info) [$?] READY> '")
        .file("rprompt", status)
        .start()
        .unwrap();
    fixture.send("(exit 3)\r");
    fixture.wait_for("\x1b[?2004h");
    let shown = fixture.wait_for(PROMPT);
    // The input fits into the 200 columns. Readline moves up to its start when
    // it counts the colors.
    let text = "x".repeat(194 - "$(touch hacked) `touch hacked` \\w [3] READY> ".len());
    fixture.send(&text);
    fixture.wait_for(&text);
    let start = fixture.run("\x01#");
    let actual = (
        shown,
        start.contains("\x1b[A"),
        fixture.home().join("hacked").exists(),
    );
    let expected = (
        "\x1b[1m$(touch hacked) `touch hacked` \\w\x1b[0m [3] ".to_string(),
        false,
        false,
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_layout_off_keeps_the_prompt() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .before("WISSETTY_PROMPT_LAYOUT=off")
        .file("rprompt", " status")
        .start()
        .unwrap();
    let actual = (
        fixture.value("$PS1"),
        fixture.value("$(wissetty_prompt_info)"),
    );
    let expected = (PROMPT.to_string(), "status".to_string());
    assert_eq!(actual, expected);
}

#[test]
fn test_status_needs_promptvars() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .theme(true)
        .before("shopt -u promptvars")
        .file("rprompt", " status")
        .spawn()
        .unwrap();
    fixture.wait_for("\x1b[?2004h");
    let actual = fixture.wait_for(PROMPT);
    let expected = "";
    assert_eq!(actual, expected);
}

#[test]
fn test_conversation_tree_needs_an_active_conversation() {
    if !is_supported() {
        return;
    }
    let mut fixture = session().start().unwrap();
    let output = fixture.run(":conversation-tree");
    let calls = fixture.calls();
    let actual = (
        output.contains("No active conversation"),
        calls
            .iter()
            .any(|call| call.args.first().is_some_and(|arg| arg == "select")),
    );
    let expected = (true, false);
    assert_eq!(actual, expected, "{output}");
}

#[test]
fn test_conversation_tree_switches_to_the_chosen_conversation() {
    if !is_supported() {
        return;
    }
    let mut fixture = session()
        .file("out-select-conversation", "child")
        .start()
        .unwrap();
    fixture.run(": hello");
    fixture.run(":ct");
    let select = fixture
        .calls()
        .into_iter()
        .map(|call| call.args)
        .find(|args| args.first().is_some_and(|arg| arg == "select"))
        .unwrap();
    let actual = (
        select,
        fixture.value("$_WISSETTY_CONVERSATION_ID $_WISSETTY_PREVIOUS_CONVERSATION_ID"),
    );
    let expected = (
        ["select", "conversation", "--parent", "c1"]
            .map(String::from)
            .to_vec(),
        "child c1".to_string(),
    );
    assert_eq!(actual, expected);
}

#[test]
fn test_plugin_does_nothing_without_interaction() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("plugin.bash");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wissetty"))
        .args(["bash", "plugin"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    std::fs::write(&plugin, output.stdout).unwrap();

    let output = std::process::Command::new(&bash().0)
        .args([
            "-c",
            "eval \"$(cat \"$1\")\"; compgen -v | grep -ci wissetty",
            "bash",
        ])
        .arg(&plugin)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    let actual = (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    );
    let expected = ("0\n".to_string(), String::new());
    assert_eq!(actual, expected);
}
