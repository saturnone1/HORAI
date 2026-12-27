//! A Model Context Protocol server on stdin and stdout: JSON-RPC 2.0, one message per line.
//!
//! It holds no state of its own. Every tool is a call to the HORAI server.

use crate::{
    client::Client,
    tools::{self, Tool},
};
use serde_json::{json, Map, Value};
use std::{
    io::{self, BufRead, Write},
    sync::Mutex,
    thread,
};

/// Newest first. The tools work the same in all of them.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "HORAI sends and receives TCP, UDP and DDS messages. Typical use: create_session, send, get_frames with after set to the sequence number send returned, and close_session at the end. Errors are JSON with code, message, field and retryable. The server must be running ('horai serve').";

struct Server<'a> {
    client: &'a Client,
    tools: Vec<Tool>,
    /// One message at a time.
    output: Mutex<Box<dyn Write + Send + 'a>>,
}

/// Answers until the input ends. Requests are handled in order, except that calls which wait do
/// not hold up the others.
pub fn serve(client: &Client, input: impl BufRead, output: impl Write + Send) -> io::Result<()> {
    let server = Server {
        client,
        tools: tools::all(),
        output: Mutex::new(Box::new(output)),
    };
    thread::scope(|scope| {
        for line in input.split(b'\n') {
            let line = line?;
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                server.write(&failure(&Value::Null, -32700, "parse error"))?;
                continue;
            };
            if server.waits(&message) {
                let server = &server;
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
    fn write(&self, message: &Value) -> io::Result<()> {
        let mut output = self.output.lock().unwrap_or_else(|e| e.into_inner());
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
        let id = id?;
        let params = &message["params"];
        let result = match method {
            "initialize" => {
                let asked = params["protocolVersion"].as_str();
                let version = VERSIONS.iter().find(|v| asked == Some(**v));
                json!({
                    "protocolVersion": version.unwrap_or(&VERSIONS[0]),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "horai", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => {
                let list: Vec<_> = self.tools.iter().map(describe).collect();
                json!({"tools": list})
            }
            "tools/call" => {
                let Some(tool) = self.tool(message) else {
                    let name = params["name"].as_str().unwrap_or_default();
                    return Some(failure(id, -32602, &format!("unknown tool: '{name}'")));
                };
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(args)) => args.clone(),
                    Some(_) => return Some(failure(id, -32602, "arguments must be an object")),
                };
                self.call(tool, args)
            }
            _ => return Some(failure(id, -32601, &format!("unknown method: '{method}'"))),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// Failures of a tool are results, so that the model gets to see them.
    fn call(&self, tool: &Tool, args: Map<String, Value>) -> Value {
        let (value, is_error) = match tools::call(self.client, tool, args) {
            Ok(value) => (value, false),
            Err(error) => (error.0, true),
        };
        let text = match value {
            Value::String(text) => text,
            value => value.to_string(),
        };
        json!({"content": [{"type": "text", "text": text}], "isError": is_error})
    }
}

fn describe(tool: &Tool) -> Value {
    json!({"name": tool.name, "description": tool.description, "inputSchema": tool.schema()})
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
    }
}
