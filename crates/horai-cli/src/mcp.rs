//! A Model Context Protocol server on stdin and stdout: JSON-RPC 2.0, one message per line.
//!
//! It holds no state of its own. Every tool is a call to the HORAI server.

use crate::{
    client::{encode, Client, Error},
    tools::{self, Caller, Tool},
};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

/// Newest first. The tools work the same in all of them.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "HORAI sends and receives TCP, UDP and DDS messages. Typical use: create_session, send, get_frames with after set to the sequence number send returned, and close_session at the end. Errors are JSON with code, message, field and retryable. The server must be running ('horai serve'). The resource horai://capabilities tells the versions and functions of both sides.";

/// The resource of a URI that is not there, as the protocol defines it.
const NO_RESOURCE: i32 = -32002;
const INVALID_PARAMS: i32 = -32602;
/// More progress messages than this help nobody.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Server<'a> {
    client: &'a Client,
    tools: Vec<Tool>,
    /// One message at a time.
    output: Mutex<Box<dyn Write + Send + 'a>>,
    /// Calls that wait, by request id, with whether they were cancelled. Others are finished
    /// before the next message is read, so nobody can cancel them.
    waiting: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

/// The request a tool works for.
struct Request<'a, 's> {
    server: &'a Server<'s>,
    cancelled: Option<Arc<AtomicBool>>,
    /// Given by clients that want to hear about progress.
    token: Option<&'a Value>,
    /// When the last progress was sent and what it was.
    last: Mutex<Option<(Instant, u64)>>,
}

impl Caller for Request<'_, '_> {
    fn cancelled(&self) -> bool {
        let cancelled = self.cancelled.as_ref();
        cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    fn progress(&self, done: u64, total: u64, message: &str) {
        let Some(token) = self.token else {
            return;
        };
        let mut last = lock(&self.last);
        if let Some((sent, before)) = *last {
            if done <= before || (sent.elapsed() < PROGRESS_EVERY && done < total) {
                return;
            }
        }
        *last = Some((Instant::now(), done));
        // When the output is gone, the answer will notice too.
        let _ = self.server.write(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {"progressToken": token, "progress": done, "total": total, "message": message}
        }));
    }
}

/// Answers until the input ends. Requests are handled in order, except that calls which wait do
/// not hold up the others.
pub fn serve(client: &Client, input: impl BufRead, output: impl Write + Send) -> io::Result<()> {
    let server = Server {
        client,
        tools: tools::all(),
        output: Mutex::new(Box::new(output)),
        waiting: Mutex::default(),
    };
    thread::scope(|scope| {
        for line in input.split(b'\n') {
            let line = line?;
            // Windows shells like to start a pipe with a byte order mark.
            let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(message) = serde_json::from_slice::<Value>(line) else {
                server.write(&failure(&Value::Null, -32700, "parse error"))?;
                continue;
            };
            if server.waits(&message) {
                let server = &server;
                // Before the next message, which may cancel it.
                server.expect(&message);
                // Nobody is left to tell when the output is gone; the input ends then too.
                scope.spawn(move || server.answer(&message));
            } else {
                server.answer(&message)?;
            }
        }
        Ok(())
    })
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

impl Server<'_> {
    /// Remembers the calls of a message, so that they can be cancelled.
    fn expect(&self, message: &Value) {
        match message {
            Value::Array(batch) => batch.iter().for_each(|message| self.expect(message)),
            _ => {
                if let Some(id) = message.get("id") {
                    lock(&self.waiting).insert(id.to_string(), Arc::default());
                }
            }
        }
    }

    fn write(&self, message: &Value) -> io::Result<()> {
        let mut output = lock(&self.output);
        // Serialized JSON contains no line breaks.
        writeln!(output, "{message}")?;
        output.flush()
    }

    fn tool(&self, message: &Value) -> Option<&Tool> {
        let name = message["params"]["name"].as_str()?;
        self.tools.iter().find(|tool| tool.name == name)
    }

    fn waits(&self, message: &Value) -> bool {
        match message {
            Value::Array(batch) => batch.iter().any(|message| self.waits(message)),
            _ => {
                message["method"] == "tools/call" && {
                    let args = &message["params"]["arguments"];
                    self.tool(message).is_some_and(|tool| (tool.waits)(args))
                }
            }
        }
    }

    fn answer(&self, message: &Value) -> io::Result<()> {
        let answer = match message {
            // Batches exist in version 2025-03-26 only.
            Value::Array(batch) if !batch.is_empty() => {
                let answers: Vec<_> = batch.iter().filter_map(|m| self.respond(m)).collect();
                (!answers.is_empty()).then_some(Value::Array(answers))
            }
            message => self.respond(message),
        };
        answer.map_or(Ok(()), |answer| self.write(&answer))
    }

    /// `None` for notifications, and for answers, which nothing here asks for.
    fn respond(&self, message: &Value) -> Option<Value> {
        let id = message.get("id");
        let valid_id = matches!(id, None | Some(Value::String(_) | Value::Number(_)));
        let Some(method) = message["method"].as_str().filter(|_| valid_id) else {
            let answer = message.get("result").or(message.get("error")).is_some();
            return (!answer).then(|| failure(&Value::Null, -32600, "invalid request"));
        };
        let params = &message["params"];
        if method == "notifications/cancelled" {
            // It may have been answered in the meantime; that is no error.
            if let Some(id) = params.get("requestId") {
                if let Some(flag) = lock(&self.waiting).get(&id.to_string()) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            return None;
        }
        let id = id?;
        let answer = self.result(id, method, message);
        let cancelled = lock(&self.waiting).remove(&id.to_string());
        // The protocol wants no answer to a request that was cancelled.
        let cancelled = cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed));
        (!cancelled).then_some(answer)
    }

    fn result(&self, id: &Value, method: &str, message: &Value) -> Value {
        let params = &message["params"];
        let result = match method {
            "initialize" => {
                let asked = params["protocolVersion"].as_str();
                let version = VERSIONS.iter().find(|v| asked == Some(**v));
                json!({
                    "protocolVersion": version.unwrap_or(&VERSIONS[0]),
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "resources": {"subscribe": false, "listChanged": false},
                        "prompts": {"listChanged": false},
                    },
                    "serverInfo": {"name": "horai", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => {
                let list: Vec<_> = self.tools.iter().map(describe).collect();
                json!({"tools": list})
            }
            "resources/list" => json!({"resources": RESOURCES.map(resource)}),
            "resources/templates/list" => {
                json!({"resourceTemplates": TEMPLATES.map(|(uri, name, description)| json!({
                    "uriTemplate": uri, "name": name, "description": description,
                    "mimeType": "application/json",
                }))})
            }
            "resources/read" => {
                let uri = params["uri"].as_str().unwrap_or_default();
                match self.read_resource(uri) {
                    Ok(value) => json!({"contents": [{
                        "uri": uri, "mimeType": "application/json", "text": value.to_string(),
                    }]}),
                    Err(Error(error)) => {
                        let missing = error["code"] == "not_found";
                        let code = if missing { NO_RESOURCE } else { -32603 };
                        let text = error["message"].as_str().unwrap_or_default();
                        let mut answer = failure(id, code, text);
                        answer["error"]["data"] = with_uri(error, uri);
                        return answer;
                    }
                }
            }
            "prompts/list" => json!({"prompts": PROMPTS.map(describe_prompt)}),
            "prompts/get" => match prompt(params) {
                Ok(prompt) => prompt,
                Err(message) => return failure(id, INVALID_PARAMS, &message),
            },
            "tools/call" => {
                let Some(tool) = self.tool(message) else {
                    let name = params["name"].as_str().unwrap_or_default();
                    return failure(id, INVALID_PARAMS, &format!("unknown tool: '{name}'"));
                };
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(args)) => args.clone(),
                    Some(_) => return failure(id, INVALID_PARAMS, "arguments must be an object"),
                };
                let request = Request {
                    server: self,
                    cancelled: lock(&self.waiting).get(&id.to_string()).cloned(),
                    token: params.pointer("/_meta/progressToken"),
                    last: Mutex::default(),
                };
                self.call(tool, args, &request)
            }
            _ => return failure(id, -32601, &format!("unknown method: '{method}'")),
        };
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    }

    fn read_resource(&self, uri: &str) -> crate::client::Result<Value> {
        if uri == CAPABILITIES {
            return Ok(self.capabilities());
        }
        let unknown = || Error::new("not_found", format!("unknown resource: '{uri}'"));
        if let Some((_, _, _, path)) = RESOURCES.iter().find(|(known, ..)| *known == uri) {
            return self.client.get(path);
        }
        let parts: Vec<_> = uri
            .strip_prefix("horai://")
            .ok_or_else(unknown)?
            .split('/')
            .collect();
        if parts.iter().any(|part| part.is_empty() || *part == "..") {
            return Err(unknown());
        }
        // Names of scenarios may be written as they are or percent-encoded.
        let id = |text: &str| encode(&decode(text));
        let path = match parts[..] {
            ["sessions", session] => format!("/sessions/{}", id(session)),
            ["sessions", session, part @ ("topics" | "frames" | "stats")] => {
                format!("/sessions/{}/{part}", id(session))
            }
            ["scenarios", name] => format!("/scenarios/{}", id(name)),
            ["runs", run] => format!("/runs/{}", id(run)),
            _ => return Err(unknown()),
        };
        self.client.get(&path)
    }

    /// What both sides are; readable also while the server is not running.
    fn capabilities(&self) -> Value {
        let names: Vec<_> = self.tools.iter().map(|tool| tool.name).collect();
        let (server, error) = match self.client.get("/status") {
            Ok(status) => (status, Value::Null),
            Err(Error(error)) => (Value::Null, error),
        };
        json!({
            "client": {"version": env!("CARGO_PKG_VERSION"), "protocol_versions": VERSIONS, "tools": names},
            "server": server,
            "server_error": error,
        })
    }

    /// Failures of a tool are results, so that the model gets to see them.
    fn call(&self, tool: &Tool, args: Map<String, Value>, request: &Request<'_, '_>) -> Value {
        let (value, is_error) = match tools::call(self.client, tool, args, request) {
            Ok(value) => (value, false),
            Err(error) => (error.0, true),
        };
        let text = match &value {
            Value::String(text) => text.clone(),
            value => value.to_string(),
        };
        let structured = match value {
            Value::Object(_) => value,
            value => json!({"result": value}),
        };
        json!({"content": [{"type": "text", "text": text}], "structuredContent": structured, "isError": is_error})
    }
}

const CAPABILITIES: &str = "horai://capabilities";

/// URI, name, description and where it is in the API.
const RESOURCES: [(&str, &str, &str, &str); 8] = [
    (
        CAPABILITIES,
        "capabilities",
        "Versions, functions and protocol versions of this client and of the server",
        "",
    ),
    (
        "horai://status",
        "status",
        "Version, DDS backend, capabilities and active sessions of the server",
        "/status",
    ),
    (
        "horai://sessions",
        "sessions",
        "All TCP, UDP and DDS sessions",
        "/sessions",
    ),
    (
        "horai://environment",
        "environment",
        "Network profile in effect, locked fields and presets",
        "/environment",
    ),
    (
        "horai://interfaces",
        "interfaces",
        "Network adapters of the server",
        "/interfaces",
    ),
    (
        "horai://samples",
        "samples",
        "Built-in samples with their scenario steps",
        "/samples",
    ),
    (
        "horai://scenarios",
        "scenarios",
        "Saved scenarios with their steps",
        "/scenarios",
    ),
    (
        "horai://runs",
        "runs",
        "Running and past scenario runs",
        "/runs",
    ),
];

const TEMPLATES: [(&str, &str, &str); 6] = [
    (
        "horai://sessions/{session_id}",
        "session",
        "Profile, state and statistics of a session",
    ),
    (
        "horai://sessions/{session_id}/frames",
        "session-frames",
        "The first 100 messages still in the log of a session; get_frames can filter and continue",
    ),
    (
        "horai://sessions/{session_id}/stats",
        "session-stats",
        "Message and byte counts of a session",
    ),
    (
        "horai://sessions/{session_id}/topics",
        "session-topics",
        "Topics, types and QoS in use of a DDS session",
    ),
    ("horai://scenarios/{name}", "scenario", "One saved scenario"),
    (
        "horai://runs/{run_id}",
        "run",
        "One scenario run with its steps",
    ),
];

fn resource((uri, name, description, _): (&str, &str, &str, &str)) -> Value {
    json!({"uri": uri, "name": name, "description": description, "mimeType": "application/json"})
}

fn with_uri(mut error: Value, uri: &str) -> Value {
    error["uri"] = uri.into();
    error
}

/// Undoes percent-encoding; what is none stays as it is.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let digits = bytes.get(at + 1..at + 3).filter(|_| bytes[at] == b'%');
        let value = digits
            .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        decoded.push(value.unwrap_or(bytes[at]));
        at += if value.is_some() { 3 } else { 1 };
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_owned())
}

fn describe(tool: &Tool) -> Value {
    json!({
        "name": tool.name,
        "title": tools::title(tool.name),
        "description": tool.description,
        "inputSchema": tool.schema(),
        "outputSchema": tools::output_schema(tool.name),
        "annotations": tools::annotations(tool.name),
    })
}

/// Name, description, argument with its description, and the text with `{}` for the argument.
const PROMPTS: [(&str, &str, &str, &str, &str); 3] = [
    (
        "inspect-session",
        "Look at a session and its recent traffic without changing it",
        "session_id",
        "Session ID from list_sessions",
        "Inspect HORAI session {} with get_session, get_topics when it is DDS by topic, and get_frames. Summarize the connection health and the traffic. Do not change the session.",
    ),
    (
        "exercise-connection",
        "Open, try and close a TCP, UDP or DDS connection",
        "transport",
        "tcp, udp or dds",
        "Use the HORAI tools to open a {} session with a target I name (ask me when it is missing), send a small diagnostic payload, read the answer with get_frames, and close the session when finished. Report what was sent and received.",
    ),
    (
        "diagnose-dds",
        "Find out why a DDS session receives nothing",
        "session_id",
        "Session ID from list_sessions",
        "HORAI DDS session {} does not receive what it should. Check get_session for matched endpoints and QoS mismatches, get_topics for the QoS and types in use, get_environment for discovery, adapter and unicast peers, and get_firewall. Name the most likely cause and the change that fixes it, but change nothing yet.",
    ),
];

fn describe_prompt((name, about, arg, arg_about, _): (&str, &str, &str, &str, &str)) -> Value {
    json!({
        "name": name,
        "description": about,
        "arguments": [{"name": arg, "description": arg_about, "required": true}],
    })
}

fn prompt(params: &Value) -> std::result::Result<Value, String> {
    let name = params["name"].as_str().unwrap_or_default();
    let (_, about, arg, _, text) = PROMPTS
        .iter()
        .find(|(known, ..)| *known == name)
        .ok_or_else(|| format!("unknown prompt: '{name}'"))?;
    let value = params["arguments"][arg]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("prompt '{name}' needs the argument '{arg}'"))?;
    let text = text.replace("{}", value);
    Ok(json!({
        "description": about,
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(input: &str) -> Vec<Value> {
        let client = Client::new("http://127.0.0.1:1", Some("t".into()));
        let mut output = Vec::new();
        serve(&client, input.as_bytes(), &mut output).unwrap();
        let lines = String::from_utf8(output).unwrap();
        lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn protocol_errors_and_notifications() {
        let answers = exchange(concat!(
            "{oops\n",
            "\r\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\r\n",
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"send","arguments":[]}}"#,
            "\n",
            "[]\n",
            r#"[{"jsonrpc":"2.0","id":"a","method":"ping"},{"jsonrpc":"2.0","method":"x"}]"#,
        ));
        let codes: Vec<_> = answers
            .iter()
            .map(|a| a["error"]["code"].as_i64())
            .collect();
        assert_eq!(
            codes,
            [
                Some(-32700),
                Some(-32600),
                Some(-32601),
                Some(-32602),
                Some(-32602),
                Some(-32600),
                None
            ]
        );
        assert_eq!(answers[2]["id"], 2);
        assert_eq!(answers[6], json!([{"jsonrpc":"2.0","id":"a","result":{}}]));
    }

    #[test]
    fn versions_are_negotiated() {
        for (asked, expected) in [("2024-11-05", "2024-11-05"), ("1999-01-01", VERSIONS[0])] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":asked}});
            let answer = &exchange(&request.to_string())[0]["result"];
            assert_eq!(answer["protocolVersion"], expected);
        }
    }

    #[test]
    fn a_missing_server_is_a_tool_error() {
        let answers = exchange(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_sessions"}}"#,
        );
        let result = &answers[0]["result"];
        assert_eq!(result["isError"], true);
        let text = result["content"][0]["text"].as_str().unwrap();
        let error: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            (&error["code"], &error["retryable"]),
            (&json!("unreachable"), &json!(true))
        );
        assert_eq!(result["structuredContent"]["code"], "unreachable");
    }

    #[test]
    fn resources_prompts_schemas_and_bom_are_supported() {
        let answers = exchange(concat!(
            "\u{feff}",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/templates/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"prompts/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":5,"method":"prompts/get","params":{"name":"inspect-session","arguments":{"session_id":"s-1"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/list"}"#,
        ));
        assert_eq!(answers.len(), 6);
        assert!(answers[0]["result"]["capabilities"]["resources"].is_object());
        assert_eq!(
            answers[1]["result"]["resources"].as_array().unwrap().len(),
            RESOURCES.len()
        );
        assert_eq!(
            answers[2]["result"]["resourceTemplates"]
                .as_array()
                .unwrap()
                .len(),
            TEMPLATES.len()
        );
        assert_eq!(
            answers[3]["result"]["prompts"].as_array().unwrap().len(),
            PROMPTS.len()
        );
        assert!(answers[4]["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("s-1"));
        let tool = &answers[5]["result"]["tools"][0];
        assert!(tool["outputSchema"].is_object());
        assert!(tool["annotations"].is_object());
    }
}
