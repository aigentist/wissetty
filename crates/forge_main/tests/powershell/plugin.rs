//! Tests of the plugin in an interactive PowerShell.

use std::process::Command;

use bstr::ByteSlice;
use pretty_assertions::assert_eq;

use crate::terminal::{Session, Terminal, generated, pwsh};

const COMMANDS: &str = "COMMAND TYPE DESCRIPTION\nsage AGENT Research\nmuse AGENT Plans\nwissetty AGENT Code\nreview CUSTOM Reviews\ntools COMMAND Tools";

/// The list while the experiment with the MCP commands is on
const MCP_COMMANDS: &str = "COMMAND TYPE DESCRIPTION\nmcp COMMAND a\nmcp-show COMMAND b\nmcp-login COMMAND c\nmcp-logout COMMAND d\nmcp-reload COMMAND e\nmcp-edit COMMAND f\nmcp-toggle COMMAND g\n";

/// Answers to all queries of the plugin.
fn session() -> Session {
    Session::default().answers(vec![
        ("conversation new", "id-1"),
        ("list commands", COMMANDS),
        ("list agents", "ID TITLE\nsage Research\nwissetty Code"),
        ("select model", "gpt-5\nopenai"),
        ("select provider", "open_ai"),
        ("select reasoning-effort", "high"),
        ("select conversation", "id-9"),
        ("select file", "a b.txt"),
        ("select command", "review"),
        ("config get provider", "OpenAI"),
        ("suggest", "Set-Content out.txt 'a b'"),
        ("commit", "it's done\n\n\"$x\""),
        ("conversation show --md", "Zażółć\nend"),
        ("tools", "ok"),
    ])
}

const MODES: [&str; 3] = ["Windows", "Emacs", "Vi"];

fn mode(mode: &str) -> String {
    format!("Set-PSReadLineOption -EditMode {mode}")
}

#[test]
fn test_prompt_arrives_unchanged_in_every_mode() {
    for name in MODES {
        let Some(mut fixture) = session().before(mode(name)).start() else {
            return;
        };
        let expected = [
            r#"it's "a" $HOME `x` > o | b; c & d \" ąę 日本 %PATH%"#,
            r"ends with \",
        ];
        for text in expected {
            fixture.run(&format!(": {text}"));
        }
        let actual = fixture.prompts();
        assert_eq!(actual, expected, "{name}");
        assert_eq!(fixture.file("o"), "");
    }
}

#[test]
fn test_pasted_lines_are_one_prompt() {
    for name in MODES {
        let Some(mut fixture) = session().before(mode(name)).start() else {
            return;
        };
        fixture.run(": one\rtwo it's\r\r  three");
        let actual = fixture.prompts();
        let expected = ["one\ntwo it's\n\n  three"];
        assert_eq!(actual, expected, "{name}");
    }
}

#[test]
fn test_vi_command_mode_submits() {
    let Some(mut fixture) = session().before(mode("Vi")).start() else {
        return;
    };
    fixture.send(": from command mode\x1b");
    std::thread::sleep(std::time::Duration::from_millis(700));
    fixture.run("");
    let actual = fixture.prompts();
    let expected = ["from command mode"];
    assert_eq!(actual, expected);
}

#[test]
fn test_ordinary_lines_and_history() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    fixture.run(": first");
    fixture.run("$a = 5; :label foreach ($i in 1) { $a++ }");
    let actual = [
        fixture.value("$a"),
        fixture.prompts().join("|"),
        fixture.file("history.txt").lines().next().unwrap().into(),
    ];
    let expected = ["6", "first", ": first"];
    assert_eq!(actual, expected);
}

#[test]
fn test_status_reaches_prompt_and_reader_of_the_user() {
    let before = "
        $global:Original = $function:PSConsoleHostReadLine
        function global:PSConsoleHostReadLine {
            $global:Read = \"$?,$LASTEXITCODE\"; & $Original
        }
        function prompt {
            $global:Seen = \"$?,$LASTEXITCODE\"; $global:Prompts++; \"READY$Prompts> \"
        }";
    let Some(mut fixture) = session().before(before).theme(true).start() else {
        return;
    };
    fixture.run("& (Get-Process -Id $PID).Path -NoProfile -Command 'exit 7'");
    let failed = fixture.value("\"$Seen $Read $LASTEXITCODE\"");
    let passed = fixture.value("\"$Seen $Read\"");
    let actual = [failed, passed];
    let expected = ["False,7 False,7 7", "True,7 True,7"];
    assert_eq!(actual, expected);
}

/// Returns the prompts of the user as the theme shows them.
fn themed(fixture: &mut Terminal, prompts: &[&str]) -> Vec<String> {
    let prompts = prompts.join(", ");
    fixture.run(&format!(
        "$shown = & (Get-Module Wissetty) {{ param($all) $saved = $PreviousPrompt; \
         foreach ($one in $all) {{ $script:PreviousPrompt = {{ $one }}; prompt }}; \
         $script:PreviousPrompt = $saved }} @({prompts})"
    ));
    let shown =
        fixture.value("($shown -join '|').Replace(\"`n\", '/').Replace(\"`e\", 'ESC').Trim()");
    shown.split('|').map(str::to_string).collect()
}

#[test]
fn test_theme_splits_the_prompt() {
    let Some(mut fixture) = session().theme(true).start() else {
        return;
    };
    let actual = themed(
        &mut fixture,
        &[
            "'PS C:\\a> '",
            "'PS C:\\a>> '",
            "\"`e[32mhome $`e[0m \"",
            "\"`nhome> \"",
            "\"home`n> \"",
            "'> '",
            "'home'",
        ],
    );
    let expected = [
        "PS C:\\a/❯ ",
        "PS C:\\a/❯❯ ",
        "ESC[32mhome ESC[0m/❯ ",
        "/home/❯ ",
        "home/> ",
        "❯ ",
        "home/❯",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_status_and_inline_layout() {
    let Some(mut fixture) = Session::default()
        .theme(true)
        .answers(vec![("powershell rprompt", "STATUS")])
        .start()
    else {
        return;
    };
    let split = themed(&mut fixture, &["\"`nhome> \"", "\"home`n> \""]);
    fixture.send("$env:WISSETTY_PROMPT_LAYOUT = 'inline'\r");
    fixture.wait_for("STATUS READY");
    fixture.send("Set-Content lines.txt (Get-PSReadLineOption).ExtraPromptLineCount\r");
    fixture.wait_for("STATUS READY");
    let actual = [split.concat(), fixture.file("lines.txt").trim().to_string()];
    let expected = ["/STATUS/home/❯ STATUS/home/>", "0"];
    assert_eq!(actual, expected);
}

#[test]
fn test_status_in_a_prompt_of_the_user() {
    let before = "
        $env:WISSETTY_PROMPT_LAYOUT = 'off'
        function prompt {
            $status = wissetty_prompt_info
            $global:Seen = \"$?,$LASTEXITCODE,$status\"; $global:Prompts++; \"READY$Prompts> \"
        }";
    // The theme is loaded here because the session would wait for its sign
    for theme in ["", "Get-Content -Raw theme.txt | Invoke-Expression"] {
        let Some(mut fixture) = Session::default()
            .before(before)
            .after(theme)
            .answers(vec![("powershell rprompt", "STATUS")])
            .start()
        else {
            return;
        };
        fixture.run("& (Get-Process -Id $PID).Path -NoProfile -Command 'exit 7'");
        let failed = fixture.value("$Seen");
        let passed = fixture.value("$Seen");
        let shown = fixture.value("(prompt) -replace '\\d+'");
        let lines = fixture.value("(Get-PSReadLineOption).ExtraPromptLineCount");
        let actual = [failed, passed, shown, lines];
        let expected = ["False,7,STATUS", "True,7,STATUS", "READY>", "0"];
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_line_count_of_the_prompt() {
    let before = "Set-PSReadLineOption -ExtraPromptLineCount 1";
    let load = "Get-Content -Raw plugin.txt | Invoke-Expression; \
                Get-Content -Raw theme.txt | Invoke-Expression";
    let Some(mut fixture) = Session::default()
        .before(before)
        .theme(true)
        .answers(vec![("powershell rprompt", "STATUS")])
        .start()
    else {
        return;
    };
    let count = "(Get-PSReadLineOption).ExtraPromptLineCount";
    let first = fixture.value(count);
    fixture.run(load);
    let again = fixture.value(count);
    // Without the module there is no prompt to wait for
    fixture.send(&format!(
        "Remove-Module Wissetty; Set-Content lines.txt {count}; 'DO' + 'NE'\r"
    ));
    fixture.wait_for("DONE");
    let removed = fixture.file("lines.txt").trim().to_string();
    // One line of the user, the status and the split prompt
    let actual = [first, again, removed];
    let expected = ["3", "3", "1"];
    assert_eq!(actual, expected);
}

#[test]
fn test_user_keys_are_kept() {
    let before = "
        Set-PSReadLineKeyHandler Enter { $global:Mine++
            [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine() }
        Set-PSReadLineKeyHandler Tab {
            [Microsoft.PowerShell.PSConsoleReadLine]::Insert('tab') }
        Set-PSReadLineKeyHandler Alt+v {
            [Microsoft.PowerShell.PSConsoleReadLine]::Insert('v') }
        Set-PSReadLineKeyHandler Ctrl+g {
            [Microsoft.PowerShell.PSConsoleReadLine]::Insert('$g') }";
    let Some(mut fixture) = session().before(before).start() else {
        return;
    };
    // .NET knows Alt+V only when no other key follows in the same input
    fixture.send("$x = '\t\x1bv");
    fixture.wait_for("tabv");
    fixture.run("\x07'");
    fixture.run(": text");
    let actual = [fixture.value("\"$x $Mine\""), fixture.prompts().join("|")];
    let expected = ["tabv$g 2", "text"];
    assert_eq!(actual, expected);
}

#[test]
fn test_alt_v_attaches_the_image_at_the_cursor() {
    for name in MODES {
        let fixture = Session::default()
            .answers(vec![
                ("conversation new", "id-1"),
                ("powershell paste-image", "@[/tmp/ą b.png]"),
            ])
            .before(mode(name));
        let Some(mut fixture) = fixture.start() else {
            return;
        };
        fixture.send(": see  end\x1b[D\x1b[D\x1b[D\x1b[D\x1bv");
        fixture.wait_for("b.png]");
        fixture.run("");
        let actual = (name, fixture.prompts());
        let expected = (name, vec!["see @[/tmp/ą b.png] end".to_string()]);
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_alt_v_shows_a_message_and_keeps_the_line() {
    let fixture = Session::default().answers(vec![
        ("conversation new", "id-1"),
        ("powershell paste-image", "There is no image."),
    ]);
    let Some(mut fixture) = fixture.start() else {
        return;
    };
    fixture.send(": text\x1bv");
    fixture.wait_for("There is no image.");
    fixture.send("\r");
    // The key draws the prompt again, so a prompt does not show that Enter ran
    let actual = fixture.wait_for_sent();
    let expected = ["text"];
    assert_eq!(actual, expected);
}

#[test]
fn test_loading_again_replaces_the_plugin() {
    let load = "Get-Content -Raw plugin.txt | Invoke-Expression\n\
                Get-Content -Raw theme.txt | Invoke-Expression\n";
    let before = "Set-PSReadLineKeyHandler Enter { $global:Mine++
            [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine() }";
    let Some(mut fixture) = Session::default()
        .before(before)
        .theme(true)
        .answers(vec![
            ("conversation new", "id-1"),
            ("powershell rprompt", "STATUS"),
            ("suggest", "Set-Content out.txt 1"),
        ])
        .after(load)
        .start()
    else {
        return;
    };
    let output = fixture.run(": text");
    fixture.run(":suggest x");
    fixture.wait_for("Set-Content");
    fixture.run("");
    let actual = [
        output.matches("STATUS").count().to_string(),
        fixture.prompts().join("|"),
        fixture.file("out.txt").trim().to_string(),
        fixture.value("\"$(@(Get-Module Wissetty).Count) $Mine\""),
    ];
    let expected = ["1", "text", "1", "1 2"];
    assert_eq!(actual, expected);
}

#[test]
fn test_agents_and_custom_commands() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    let unknown = fixture.run(":nothing here");
    assert!(unknown.contains("Command 'nothing' not found"));
    let active = fixture.run(":plan");
    assert!(active.contains("MUSE is now the active agent"));
    for line in [
        ": one",
        ":ask two",
        ":review",
        ":review a 'b'",
        ":act three",
    ] {
        fixture.run(line);
    }
    let missing = fixture.run(":agent none");
    assert!(missing.contains("Agent 'none' not found"));
    fixture.run(":tools");

    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join("|"))
        .filter(|line| line.starts_with("--agent"))
        .collect();
    let expected = [
        "--agent|muse|-p|one|--cid|id-1",
        "--agent|sage|-p|two|--cid|id-1",
        "--agent|sage|cmd|execute|--cid|id-1|--|review",
        "--agent|sage|cmd|execute|--cid|id-1|--|review|a 'b'",
        "--agent|wissetty|-p|three|--cid|id-1",
        "--agent|wissetty|list|tools|wissetty",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_session_overrides() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    for line in [
        ":model gpt",
        ":re",
        ":skill",
        ":login",
        ":skill",
        ":config-reload",
        ":skill",
    ] {
        fixture.run(line);
    }
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .filter(|(arguments, _)| arguments.ends_with(&["skill".to_string()]))
        .map(|(_, variables)| variables.join(" "))
        .collect();
    let context = "_WISSETTY_TERM";
    assert!(!actual.join("").contains(context));
    let expected = [
        "WISSETTY_SESSION__MODEL_ID=gpt-5 WISSETTY_SESSION__PROVIDER_ID=openai WISSETTY_REASONING__EFFORT=high",
        "WISSETTY_REASONING__EFFORT=high",
        "",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_copy_over_ssh_sends_the_text_to_the_terminal() {
    // Without a display xclip cannot change the clipboard of the developer
    let settings = "$env:SSH_CONNECTION = '10.0.0.1 1 10.0.0.2 22'\n$env:DISPLAY = $null";
    let Some(mut fixture) = session().before(settings).start() else {
        return;
    };
    fixture.run(":new hello");
    let output = fixture.run(":copy");
    let actual = (
        output.contains("Sent to the terminal with OSC 52"),
        output.contains("Copied"),
    );
    let expected = (true, false);
    assert_eq!(actual, expected, "{output}");
    // The console of Windows may change or drop the sequence
    if cfg!(unix) {
        let actual = fixture
            .raw()
            .matches("\x1b]52;c;WmHFvMOzxYLEhwplbmQ=\x07")
            .count();
        assert_eq!(actual, 1);
    }
}

#[test]
fn test_every_action_calls_wissetty() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    for line in [":copy", ":conversation-tree"] {
        assert!(fixture.run(line).contains("No active conversation"));
    }
    for line in [
        ":new hello",
        ":. go  on",
        ": . text",
        ":.text",
        ":info",
        ":dump html",
        ":dump --html",
        ":dump",
        ":d",
        ":conversation-dump",
        ":compact",
        ":conversation-compact",
        ":retry",
        ":rename a b",
        ":conversation id-2",
        ":conversation -",
        ":conversation-tree",
        ":config-model",
        ":ccm",
        ":csm",
        ":cre",
        ":config",
        ":logout",
        ":commit fix",
        ":commit previews of files",
        ":conversation-new",
        ":help",
    ] {
        fixture.run(line);
    }
    let actual = fixture.lines();
    let expected = [
        "conversation new",
        "-p hello --cid id-1",
        "-p go  on --cid id-1 --follow-up",
        "-p . text --cid id-1",
        "info --cid id-1",
        "conversation dump id-1 --html",
        "conversation dump id-1 --html",
        "conversation dump id-1",
        "conversation dump id-1",
        "conversation dump id-1",
        "conversation compact id-1",
        "conversation compact id-1",
        "conversation retry id-1",
        "conversation rename id-1 a b",
        "conversation show id-2",
        "conversation info id-2",
        "conversation show id-1",
        "conversation info id-1",
        "select conversation --parent id-1",
        "conversation show id-9",
        "conversation info id-9",
        "select model",
        "config set model openai gpt-5",
        "select model",
        "config set commit openai gpt-5",
        "select model",
        "config set suggest openai gpt-5",
        "select reasoning-effort",
        "config set reasoning-effort high",
        "config list",
        "select provider --configured",
        "provider logout open_ai",
        "commit --max-diff 100000 fix",
        "commit --max-diff 100000 previews of files",
        "banner",
        "list command",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_worktree_command_passes_the_conversation() {
    let Some(mut fixture) = session().answers(vec![("conversation new", "c1")]).start() else {
        return;
    };
    fixture.run(":worktree");
    fixture.run(": hello");
    fixture.run(":worktree");
    fixture.run(":worktree  leave ");
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join("|"))
        .filter(|call| call.contains("worktree"))
        .collect();
    let expected = [
        "--agent|wissetty|conversation|worktree|c1",
        "--agent|wissetty|conversation|worktree|c1|leave",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_restricted_command_passes_the_state() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    fixture.run(":restricted");
    fixture.run(":restricted  off ");
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join("|"))
        .filter(|call| call.contains("restricted"))
        .collect();
    let expected = [
        "--agent|wissetty|restricted",
        "--agent|wissetty|restricted|off",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_use_the_chosen_server() {
    let Some(mut fixture) = session()
        .answers(vec![
            ("list commands", MCP_COMMANDS),
            ("select mcp", "my server"),
        ])
        .start()
    else {
        return;
    };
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
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join("|"))
        .filter(|call| call.contains("mcp"))
        .collect();
    let expected = [
        "--agent|wissetty|mcp|list",
        "select|mcp|--query|my",
        "--agent|wissetty|mcp|show|--|my server",
        "select|mcp|--remote",
        "--agent|wissetty|mcp|login|--|my server",
        "select|mcp|--remote",
        "--agent|wissetty|mcp|logout|--|my server",
        "--agent|wissetty|mcp|reload",
        "--agent|wissetty|mcp|list",
        "--agent|wissetty|mcp|edit",
        "--agent|wissetty|mcp|toggle",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_do_nothing_without_a_choice() {
    let Some(mut fixture) = session()
        .answers(vec![("list commands", MCP_COMMANDS)])
        .start()
    else {
        return;
    };
    for line in [":mcp-show", ":mcp-login", ":mcp-logout"] {
        fixture.run(line);
    }
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join("|"))
        .filter(|call| call.contains("mcp"))
        .collect();
    let expected = ["select|mcp", "select|mcp|--remote", "select|mcp|--remote"];
    assert_eq!(actual, expected);
}

#[test]
fn test_mcp_commands_do_not_exist_while_the_experiment_is_off() {
    let Some(mut fixture) = session()
        .answers(vec![
            ("conversation new", "id-1"),
            ("list commands", "COMMAND TYPE DESCRIPTION\nmcp CUSTOM Mine"),
        ])
        .start()
    else {
        return;
    };
    for line in [":mcp-show my", ":mcp"] {
        fixture.run(line);
    }
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .map(|(arguments, _)| arguments.join(" "))
        .filter(|call| call.contains("mcp"))
        .collect();
    let expected = ["--agent wissetty cmd execute --cid id-1 -- mcp"];
    assert_eq!(actual, expected);
}

#[test]
fn test_rename_chooses_the_conversation() {
    let id = "0c7d5a3e-1111-4222-8333-444455556666";
    let Some(mut fixture) = session()
        .answers(vec![
            ("select conversation", id),
            (
                "conversation stats",
                "conversation  id     x\nconversation  title  old  $(title) *",
            ),
        ])
        .start()
    else {
        return;
    };
    let inactive = fixture.run(":rename a b");
    assert!(inactive.contains("No active conversation"));
    fixture.run(":conversation id-1");
    fixture.run(":rename  a  b ");
    fixture.run(":rn id-3 c");
    fixture.run(&format!(":conversation-rename {id} c d"));
    let unnamed = fixture.run(&format!(":conversation-rename {id}"));
    assert!(unnamed.contains("Usage: :conversation-rename"));
    fixture.send(":rename\r");
    fixture.wait_for(&format!(":conversation-rename {id} old  $(title) *"));
    fixture.send(" and new\r");
    fixture.wait_for_prompt();
    let actual: Vec<String> = fixture
        .calls()
        .into_iter()
        .filter_map(|(arguments, _)| {
            let line = arguments.join("|");
            line.split_once("|conversation|rename|")
                .map(|(_, renamed)| renamed.to_string())
        })
        .collect();
    let expected = [
        "id-1|a  b".to_string(),
        "id-1|id-3 c".to_string(),
        format!("{id}|c d"),
        format!("{id}|old  $(title) * and new"),
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_commit_preview_with_a_space() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    for line in [":commit-preview the API", ":commit  preview  the API"] {
        fixture.send(&format!("{line}\r"));
        fixture.wait_for("git commit");
        fixture.send("\x03");
        fixture.wait_for_prompt();
    }
    let actual = fixture.lines();
    assert_eq!(actual.len(), 2);
    assert_eq!(actual[0], actual[1]);
    assert!(actual[0].contains("--preview"));
}

#[test]
fn test_clone_switches_the_conversation() {
    let new = "0c7d5a3e-1111-4222-8333-444455556666";
    let Some(mut fixture) = Session::default()
        .answers(vec![(
            "conversation clone",
            "Cloned to 0c7d5a3e-1111-4222-8333-444455556666",
        )])
        .start()
    else {
        return;
    };
    fixture.run(":conversation-clone id-2");
    fixture.run(":info");
    let actual = fixture.lines();
    let expected = [
        "conversation clone id-2".to_string(),
        format!("conversation show {new}"),
        format!("conversation info {new}"),
        format!("info --cid {new}"),
    ];
    assert_eq!(actual, expected);
}

/// Runs a delete command while `id-1` is active and answers the question.
/// Returns the IDs to delete and the conversation of the next prompt.
fn delete_active(
    fixture: Session,
    command: &str,
    answer: &str,
) -> Option<(Vec<String>, Option<String>)> {
    let mut fixture = fixture.start()?;
    fixture.run(": first");
    fixture.send(&format!("{command}\r"));
    fixture.wait_for("[y/N]");
    fixture.send(&format!("{answer}\r"));
    fixture.wait_for_prompt();
    fixture.run(":info");
    let lines = fixture.lines();
    let deleted = lines
        .iter()
        .filter_map(|line| line.strip_prefix("conversation delete "))
        .map(str::to_string)
        .collect();
    let active = lines
        .last()
        .and_then(|line| line.strip_prefix("info --cid "))
        .map(str::to_string);
    Some((deleted, active))
}

#[test]
fn test_delete_forgets_only_a_deleted_conversation() {
    if pwsh().is_none() {
        return;
    }
    let failing = Session::default().answers(vec![
        ("conversation new", "id-1"),
        ("conversation delete", "FAIL"),
    ]);
    let actual = [
        delete_active(session(), ":conversation-delete", "y"),
        delete_active(session(), ":delete ID-1", "YES"),
        delete_active(session(), ":delete id-1", ""),
        delete_active(failing, ":delete id-1", "y"),
    ]
    .map(Option::unwrap);
    let expected = [
        (vec!["id-9"], Some("id-1")),
        (vec!["ID-1"], None),
        (vec![], Some("id-1")),
        (vec!["id-1"], Some("id-1")),
    ]
    .map(|(deleted, active)| {
        (
            deleted.into_iter().map(str::to_string).collect::<Vec<_>>(),
            active.map(str::to_string),
        )
    });
    assert_eq!(actual, expected);
}

#[test]
fn test_question_can_be_answered() {
    let Some(mut fixture) = Session::default().answers(vec![("info", "ASK")]).start() else {
        return;
    };
    fixture.send(":info\r");
    fixture.wait_for("Question? ");
    fixture.send("yes\r");
    fixture.wait_for("Reply: yes");
    fixture.wait_for_prompt();
}

#[test]
fn test_suggestion_and_commit_message_are_placed_in_the_prompt_line() {
    for name in MODES {
        let Some(mut fixture) = session().before(mode(name)).start() else {
            return;
        };
        fixture.run(":suggest write a file");
        fixture.wait_for("Set-Content");
        fixture.run("");
        assert_eq!(fixture.file("out.txt").trim(), "a b", "{name}");

        let variables = fixture.calls().remove(0).1;
        assert_eq!(variables, ["_WISSETTY_SUGGEST_SHELL=PowerShell 7"]);

        fixture.run("function git { Set-Content args.txt ($args -join '|') -NoNewline }");
        fixture.run(":commit-preview");
        fixture.wait_for("git commit");
        fixture.run("");
        let actual = fixture.file("args.txt").replace("\r\n", "\n");
        let expected = "commit|-m|it's done\n\n\"$x\"";
        assert_eq!(actual, expected, "{name}");
    }
}

#[test]
fn test_editor_with_arguments() {
    let after = "$env:WISSETTY_EDITOR = \"& '$($env:WISSETTY_BIN.Replace(\"'\", \"''\"))'\".Substring(2) + \" --editor 'two words'\"";
    let Some(mut fixture) = session().after(after).start() else {
        return;
    };
    fixture.run(":edit first");
    fixture.wait_for("two words");
    fixture.run("");
    let actual = fixture.prompts();
    let expected = ["first\ntwo words"];
    assert_eq!(actual, expected);
    assert!(
        !fixture
            .home()
            .join(".wissetty/WISSETTY_EDITMSG.md")
            .exists()
    );

    fixture.run("$env:WISSETTY_EDITOR = 'no-such-editor'");
    let actual = fixture.run(":edit");
    assert!(actual.contains("Editor not found: no-such-editor"));
}

#[test]
fn test_tab_opens_the_pickers() {
    for name in MODES {
        let Some(mut fixture) = session().before(mode(name)).start() else {
            return;
        };
        // The prompt appears again after the picker
        fixture.send(":rev\t");
        fixture.wait_for_prompt();
        fixture.send("look at @a\t");
        fixture.wait_for_prompt();
        fixture.run(" now");
        let actual = fixture.lines();
        let expected = [
            "select command --query rev",
            "select file --query a",
            "list commands --porcelain",
            "conversation new",
            "cmd execute --cid id-1 -- review look at @[a b.txt] now",
        ];
        assert_eq!(actual, expected, "{name}");
    }
}

#[test]
fn test_tab_completes_the_command_line() {
    let Some(mut fixture) = session()
        .before("Set-PSReadLineKeyHandler Tab TabCompleteNext")
        .start()
    else {
        return;
    };
    fixture.run("Set-Content value.txt 'wissetty conv\t'");
    let actual = fixture.value(
        "(TabExpansion2 'wissetty conv' 13).CompletionMatches.CompletionText -contains 'conversation'",
    );
    let expected = "True";
    assert_eq!(actual, expected);
}

#[test]
fn test_context() {
    let Some(mut fixture) = session().start() else {
        return;
    };
    fixture.run("$null = 'a;b'");
    fixture.run("Get-Item missing");
    fixture.run("$token = 'abc'");
    fixture.run(": why");
    let actual = fixture.calls().pop().unwrap().1;
    let expected = [
        "_WISSETTY_TERM_COMMANDS=$null = 'a;b'\u{1f}Get-Item missing",
        "_WISSETTY_TERM_EXIT_CODES=0\u{1f}1",
    ];
    assert_eq!(actual, expected);
}

#[test]
fn test_context_can_be_switched_off() {
    let Some(mut fixture) = session().before("$env:WISSETTY_TERM = 'false'").start() else {
        return;
    };
    fixture.run("$null = 1");
    fixture.run(": why");
    let actual = fixture.calls().pop().unwrap().1;
    let expected: [String; 0] = [];
    assert_eq!(actual, expected);
}

#[test]
fn test_strict_settings_of_the_user() {
    let before = "Set-StrictMode -Version Latest; $ErrorActionPreference = 'Stop'
        $PSNativeCommandArgumentPassing = 'Legacy'; $PSNativeCommandUseErrorActionPreference = $true
        $Prompts = 0";
    let Some(mut fixture) = session().before(before).theme(true).start() else {
        return;
    };
    fixture.run(": a \"b\"");
    fixture.run(":tools");
    let actual = fixture.prompts();
    let expected = ["a \"b\""];
    assert_eq!(actual, expected);
}

#[test]
fn test_plugin_does_nothing_without_interaction() {
    let Some(pwsh) = pwsh() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("plugin.txt"), generated("plugin")).unwrap();
    let output = Command::new(pwsh)
        .args(["-NoProfile", "-Command"])
        .arg("Get-Content -Raw plugin.txt | Invoke-Expression; @(Get-Module Wissetty).Count")
        .current_dir(folder.path())
        .output()
        .unwrap();
    let actual = String::from_utf8(output.stdout).unwrap() + &output.stderr.to_str_lossy();
    let expected = "0";
    assert_eq!(actual.trim(), expected);
}
