//! Provider on this machine that answers from a script, for tests that run the
//! real binary.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

/// Answer of the scripted provider to one request
#[derive(Clone)]
pub enum Reply {
    Text(&'static str),
    /// Thoughts and the answer after them
    #[allow(dead_code)] // Not every test that includes this module uses it
    Reasoning(&'static str, &'static str),
    /// Names and arguments of parallel tool calls
    Calls(Vec<(&'static str, Value)>),
    /// The request fails, so the prompt stays without an answer
    Refuse,
}

/// Model and reasoning level of a request
type ModelChoice = (String, Option<String>);

/// Provider that answers from a script and keeps the messages of each request
pub struct Provider {
    pub url: String,
    pub script: Arc<Mutex<Vec<Reply>>>,
    /// Names of the tools in the last request
    pub tools: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<Vec<Value>>>>,
    /// Whole body of each request with tools
    #[allow(dead_code)] // Not every test that includes this module uses it
    pub bodies: Arc<Mutex<Vec<Value>>>,
    /// Model and reasoning level of each request
    #[allow(dead_code)] // Not every test that includes this module uses it
    pub models: Arc<Mutex<Vec<ModelChoice>>>,
}

impl Provider {
    pub fn start() -> anyhow::Result<Self> {
        let server = Server::http("127.0.0.1:0").map_err(|error| anyhow::anyhow!(error))?;
        let address = server.server_addr().to_ip().expect("The server uses TCP");
        let provider = Self {
            url: format!("http://{address}/v1/chat/completions"),
            script: Arc::default(),
            tools: Arc::default(),
            requests: Arc::default(),
            bodies: Arc::default(),
            models: Arc::default(),
        };

        let (script, requests) = (provider.script.clone(), provider.requests.clone());
        let (tools, models) = (provider.tools.clone(), provider.models.clone());
        let bodies = provider.bodies.clone();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                if *request.method() == Method::Get {
                    let models = json!({ "data": [{ "id": "local-model" }] });
                    let _ = request.respond(Response::from_string(models.to_string()));
                    continue;
                }
                let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
                // Only the requests for a title and a shell command have no
                // tools
                let Some(definitions) = body.get("tools").and_then(Value::as_array) else {
                    let is_command = body["response_format"]
                        .to_string()
                        .contains("shell_command");
                    let text = if is_command {
                        r#"{"command":"ls"}"#
                    } else {
                        "Title"
                    };
                    respond(request, &Reply::Text(text), 0);
                    continue;
                };
                *tools.lock().unwrap() = definitions
                    .iter()
                    .filter_map(|tool| Some(tool["function"]["name"].as_str()?.to_string()))
                    .collect();
                models.lock().unwrap().push((
                    body["model"].as_str().unwrap_or_default().to_string(),
                    body["reasoning_effort"].as_str().map(str::to_string),
                ));
                let messages = body["messages"].as_array().unwrap().clone();
                bodies.lock().unwrap().push(body);
                let is_complete = has_complete_tool_calls(&messages);
                let number = {
                    let mut requests = requests.lock().unwrap();
                    requests.push(messages);
                    requests.len()
                };
                // A test delays the answer while it holds the lock
                let reply = script.lock().unwrap().remove(0);
                // Real providers refuse a tool call without its result
                let reply = if is_complete { reply } else { Reply::Refuse };
                respond(request, &reply, number);
            }
        });
        Ok(provider)
    }

    /// Returns the requests since the last call
    pub fn take_requests(&self) -> Vec<Vec<Value>> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

/// Sends a reply in the format of a streamed chat completion
fn respond(request: Request, reply: &Reply, number: usize) {
    let (delta, reason) = match reply {
        Reply::Text(text) => (json!({ "content": text }), "stop"),
        Reply::Reasoning(thought, text) => (
            json!({ "reasoning_content": thought, "content": text }),
            "stop",
        ),
        Reply::Calls(calls) => {
            let calls: Vec<_> = calls
                .iter()
                .enumerate()
                .map(|(index, (name, arguments))| {
                    json!({
                        "index": index,
                        "id": format!("call-{number}-{index}"),
                        "type": "function",
                        "function": { "name": name, "arguments": arguments.to_string() },
                    })
                })
                .collect();
            (json!({ "tool_calls": calls }), "tool_calls")
        }
        Reply::Refuse => {
            let _ = request.respond(Response::from_string("{}").with_status_code(400));
            return;
        }
    };
    let chunk = json!({
        "id": "completion",
        "model": "scripted",
        "choices": [{ "index": 0, "delta": delta, "finish_reason": reason }],
        // Much more than the messages, like the tool definitions in real usage
        "usage": { "prompt_tokens": 50_000, "completion_tokens": 10, "total_tokens": 50_010 },
    });
    let header = Header::from_bytes("Content-Type", "text/event-stream").unwrap();
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    let _ = request.respond(Response::from_string(body).with_header(header));
}

/// Checks that the results of all tool calls directly follow their calls
fn has_complete_tool_calls(messages: &[Value]) -> bool {
    let mut open: Vec<&Value> = vec![];
    for message in messages {
        if message["role"] == "tool" {
            let Some(index) = open.iter().position(|id| **id == message["tool_call_id"]) else {
                return false;
            };
            open.remove(index);
        } else if !open.is_empty() {
            return false;
        } else {
            open.extend(
                message["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|call| &call["id"]),
            );
        }
    }
    open.is_empty()
}
