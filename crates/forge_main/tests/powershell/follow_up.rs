//! The line for the next prompt with the real program, because Windows reads
//! the keys of a terminal in its own way.

use std::time::Duration;

use pretty_assertions::assert_eq;

use crate::scripted_provider::{Provider, Reply};
use crate::terminal::{BINARY, Session};

const HINT: &str = "next prompt | ESC - end";

/// Returns a session in which the plugin starts the real program.
fn session(provider: &Provider) -> Session {
    Session::default().before(format!(
        r#"$env:WISSETTY_BIN = '{BINARY}'
$env:WISSETTY_CONFIG = "$PWD"
Set-Content .credentials.json '[{{"id":"scripted","auth_details":{{"api_key":"test"}}}}]'
Set-Content .wissetty.toml @'
follow_up = true

[session]
provider_id = "scripted"
model_id = "scripted"

[updates]
auto_update = false

[[providers]]
id = "scripted"
url = "{}"
models = [{{ id = "scripted", context_length = 200000, tools_supported = true }}]
response_type = "OpenAI"
'@"#,
        provider.url
    ))
}

#[test]
fn test_enter_sends_the_next_prompt_and_escape_ends() {
    let provider = Provider::start().unwrap();
    let Some(mut fixture) = session(&provider).start() else {
        return;
    };
    provider
        .script
        .lock()
        .unwrap()
        .extend(["First answer", "Second answer"].map(Reply::Text));

    fixture.send(":. start\r");
    for (answer, keys) in [("First answer", "go on\r"), ("Second answer", "\x1b")] {
        fixture.wait_for(answer);
        fixture.wait_for(HINT);
        std::thread::sleep(Duration::from_millis(300));
        fixture.send(keys);
    }
    fixture.wait_for_prompt();

    let actual: Vec<_> = provider
        .take_requests()
        .iter()
        .map(|messages| {
            let prompt = messages.last().unwrap().to_string();
            (prompt.contains("start"), prompt.contains("go on"))
        })
        .collect();
    let expected = vec![(true, false), (false, true)];
    assert_eq!(actual, expected);
}
