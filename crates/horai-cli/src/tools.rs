//! Everything a client can ask for, as one table. MCP publishes it as it is; the command line
//! translates its arguments into the same calls.

use crate::client::{encode, Client, Error, Result};
use serde_json::{json, Map, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the arguments by name.
    properties: Value,
    required: &'static [&'static str],
    /// May take as long as `wait_ms` says.
    pub waits: bool,
    run: fn(&Client, &Args) -> Result<Value>,
}

pub struct Args(Map<String, Value>);

impl Args {
    /// A value for a path or query; the server checks its type.
    fn text(&self, name: &str) -> String {
        match &self.0[name] {
            Value::String(text) => encode(text),
            other => encode(&other.to_string()),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    fn session(&self, rest: &str) -> String {
        format!("/sessions/{}{rest}", self.text("session_id"))
    }

    /// `?a=1&b=2` with those of the names that were given.
    fn query(&self, names: &[&str]) -> String {
        let given = names.iter().filter(|name| self.has(name));
        let pairs: Vec<_> = given
            .map(|name| format!("{name}={}", self.text(name)))
            .collect();
        if pairs.is_empty() {
            String::new()
        } else {
            format!("?{}", pairs.join("&"))
        }
    }

    /// The request body: every argument except these.
    fn body_without(&self, names: &[&str]) -> Value {
        let mut body = self.0.clone();
        body.retain(|name, _| !names.contains(&name.as_str()));
        Value::Object(body)
    }

    fn wait(&self, default_ms: u64) -> Result<Duration> {
        let wait = self
            .0
            .get("wait_ms")
            .map_or(Some(default_ms), Value::as_u64);
        wait.map(Duration::from_millis)
            .ok_or_else(|| Error::argument("wait_ms", "wait_ms must be a whole number"))
    }
}

impl Tool {
    pub fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": self.properties,
            "required": self.required,
            "additionalProperties": false,
        })
    }
}

/// Runs a tool. Arguments that are null count as absent, unknown ones are refused: ignoring a
/// misspelled filter would silently give a wrong answer.
pub fn call(client: &Client, tool: &Tool, mut args: Map<String, Value>) -> Result<Value> {
    args.retain(|_, value| !value.is_null());
    if let Some(name) = args.keys().find(|name| tool.properties.get(name).is_none()) {
        return Err(Error::argument(
            name,
            format!("{} has no argument '{name}'", tool.name),
        ));
    }
    if let Some(name) = tool.required.iter().find(|name| !args.contains_key(**name)) {
        return Err(Error::argument(
            name,
            format!("{} needs '{name}'", tool.name),
        ));
    }
    (tool.run)(client, &Args(args))
}

fn payload_properties() -> Value {
    json!({
        "text": {"type": "string", "description": "Payload as UTF-8 text"},
        "json": {"type": "string", "description": "Payload as JSON text; checked and sent without extra whitespace. Required form for DDS"},
        "hex": {"type": "string", "description": "Payload as hex, such as \"02 48 69 03\""},
        "blocks": {
            "type": "array",
            "description": "Payload built from blocks in order: {\"kind\":\"ctrl\",\"ctrl\":\"STX\"}, {\"kind\":\"hex\",\"val\":\"ff 00\"}, {\"kind\":\"int\",\"intType\":\"u8|u16be|u16le|u32be|u32le\",\"val\":\"1\"} or {\"kind\":\"str\",\"val\":\"abc\"}, each with an optional \"label\"",
            "items": {"type": "object"},
        },
        "checksum": checksum_property("Computed over the payload and appended to it"),
    })
}

fn checksum_property(description: &str) -> Value {
    json!({
        "type": "string",
        "enum": ["sum8", "sum16", "xor", "crc16m", "crc16c"],
        "description": format!("{description}. crc16m is Modbus (little endian), crc16c is CCITT-FALSE (big endian)"),
    })
}

fn with(mut base: Value, more: Value) -> Value {
    if let (Value::Object(base), Value::Object(more)) = (&mut base, more) {
        base.extend(more);
    }
    base
}

fn session_and(more: Value) -> Value {
    with(
        json!({"session_id": {"type": "string", "description": "From create_session or list_sessions"}}),
        more,
    )
}

fn filter_property() -> Value {
    json!({
        "type": "string",
        "description": "Display filter, such as: rx && payload contains \"OK\", ip.addr == 127.0.0.1, udp.port == 9001, frame.len > 20, hex contains \"ff 00\", err. Combine with && || ! ( )",
    })
}

fn after_property() -> Value {
    json!({"type": "integer", "minimum": 0, "description": "Only what follows this sequence number"})
}

fn name_property(what: &str) -> Value {
    json!({"name": {"type": "string", "description": what}})
}

const STEPS: &str = "Steps in order: {\"kind\":\"send\",\"mode\":\"text|json|hex\",\"payload\":\"..\",\"to\":\"\",\"checksum\":\"crc16m\"}, {\"kind\":\"delay\",\"ms\":200}, {\"kind\":\"expect\",\"match\":\"text|hex\",\"pattern\":\"..\",\"timeout\":1500} or {\"kind\":\"loop\",\"count\":3}. A send passes once the session confirmed it, an expect reads from the preceding send, a loop repeats everything above it";

fn steps_property() -> Value {
    json!({"type": "array", "items": {"type": "object"}, "description": STEPS})
}

pub fn all() -> Vec<Tool> {
    vec![
        Tool {
            name: "list_interfaces",
            description: "Lists the network interfaces of the host, for the bind address of a session.",
            properties: json!({}),
            required: &[],
            waits: false,
            run: |client, _| client.get("/interfaces"),
        },
        Tool {
            name: "create_session",
            description: "Opens a TCP client, UDP or DDS session and returns it with its id. It runs on the server until it is closed; the browser UI and other clients see it too.",
            properties: json!({
                "transport": {"type": "string", "enum": ["tcp", "udp", "dds"]},
                "target": {"type": "string", "description": "tcp, udp: remote ip:port"},
                "bind": {"type": "string", "description": "Local ip:port. Required for udp, where port 0 picks a free one; optional for tcp"},
                "framing": {"type": "string", "enum": ["lf", "crlf", "raw", "len2be", "len4be"], "description": "tcp: how messages are separated, lf by default"},
                "xml": {"type": "string", "description": "dds: name of an XML file on the server"},
                "participant": {"type": "string", "description": "dds: Library::Participant"},
                "writer": {"type": "string", "description": "dds: Publisher::Writer, or empty"},
                "reader": {"type": "string", "description": "dds: Subscriber::Reader, or empty"},
            }),
            required: &["transport"],
            waits: false,
            run: |client, args| client.post("/sessions", &args.body_without(&[])),
        },
        Tool {
            name: "list_sessions",
            description: "Lists all sessions, including ended ones whose log is still readable.",
            properties: json!({}),
            required: &[],
            waits: false,
            run: |client, _| client.get("/sessions"),
        },
        Tool {
            name: "get_session",
            description: "Shows the profile, local address, state, statistics and log range of a session.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.get(&args.session("")),
        },
        Tool {
            name: "close_session",
            description: "Closes a session and frees its port. Its log is deleted unless keep_log is true.",
            properties: session_and(json!({"keep_log": {"type": "boolean"}})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.delete(&args.session(&args.query(&["keep_log"]))),
        },
        Tool {
            name: "send",
            description: "Sends one message, given as exactly one of text, json, hex or blocks. Succeeds only when the session sent it and returns its sequence number; a refused message is an error with code 'rejected'. To read the answer, call get_frames with after set to that number.",
            properties: session_and(with(
                payload_properties(),
                json!({
                    "to": {"type": "string", "description": "udp: ip:port to use instead of the target"},
                    "req_id": {"type": "string", "description": "Your id for this message, returned with the outcome"},
                }),
            )),
            required: &["session_id"],
            waits: false,
            run: |client, args| {
                client.post(&args.session("/send"), &args.body_without(&["session_id"]))
            },
        },
        Tool {
            name: "get_frames",
            description: "Returns sent, received and refused messages in order. Continue with after set to the returned cursor. With wait_ms it waits until at least one matches.",
            properties: session_and(json!({
                "after": after_property(),
                "filter": filter_property(),
                "limit": {"type": "integer", "minimum": 0, "maximum": 1000, "description": "100 by default"},
                "wait_ms": {"type": "integer", "minimum": 0, "description": "0 by default"},
            })),
            required: &["session_id"],
            waits: true,
            run: get_frames,
        },
        Tool {
            name: "dissect_frame",
            description: "Splits one message into named fields with byte offsets. IP, TCP and UDP headers are reconstructed and marked synthetic.",
            properties: session_and(json!({"seq": {"type": "integer", "minimum": 1}})),
            required: &["session_id", "seq"],
            waits: false,
            run: |client, args| {
                client.get(&args.session(&format!("/frames/{}/dissection", args.text("seq"))))
            },
        },
        Tool {
            name: "check_filter",
            description: "Checks a display filter without a session. An error tells the position.",
            properties: json!({"filter": filter_property()}),
            required: &["filter"],
            waits: false,
            run: |client, args| {
                client.get(&format!("/filters/check{}", args.query(&["filter"])))?;
                Ok(json!({"valid": true}))
            },
        },
        Tool {
            name: "build_packet",
            description: "Shows the bytes that send would transmit for the same payload arguments, without sending.",
            properties: payload_properties(),
            required: &[],
            waits: false,
            run: |client, args| client.post("/packets/build", &args.body_without(&[])),
        },
        Tool {
            name: "compute_checksum",
            description: "Computes one checksum of a payload, or all of them, in wire byte order.",
            properties: {
                let mut properties = with(
                    payload_properties(),
                    json!({"algorithm": checksum_property("All of them when absent")}),
                );
                if let Value::Object(properties) = &mut properties {
                    properties.remove("checksum");
                }
                properties
            },
            required: &[],
            waits: false,
            run: |client, args| client.post("/packets/checksum", &args.body_without(&[])),
        },
        Tool {
            name: "get_dds_schema",
            description: "Describes DDS XML: types with fields and a sample message, topics, writers, readers and QoS. Give either the name of a file on the server or the XML text.",
            properties: json!({
                "file": {"type": "string", "description": "Name of an XML file on the server"},
                "xml": {"type": "string", "description": "XML text"},
                "source": {"type": "string", "description": "Label for the XML text"},
            }),
            required: &[],
            waits: false,
            run: |client, args| match (args.has("file"), args.0.get("xml")) {
                (true, None) => client.get(&format!("/dds/schema{}", args.query(&["file"]))),
                (false, Some(Value::String(xml))) => {
                    let path = format!("/dds/schema{}", args.query(&["source"]));
                    client.request("POST", &path, Some(xml.clone()))
                }
                _ => Err(Error::argument("file", "give either file or xml, as text")),
            },
        },
        Tool {
            name: "list_scenarios",
            description: "Lists the saved scenarios with their steps.",
            properties: json!({}),
            required: &[],
            waits: false,
            run: |client, _| client.get("/scenarios"),
        },
        Tool {
            name: "get_scenario",
            description: "Returns one saved scenario.",
            properties: name_property("Name of the scenario"),
            required: &["name"],
            waits: false,
            run: |client, args| client.get(&format!("/scenarios/{}", args.text("name"))),
        },
        Tool {
            name: "save_scenario",
            description: "Saves a scenario, replacing one with the same name.",
            properties: with(
                name_property("1 to 100 characters"),
                json!({"steps": steps_property()}),
            ),
            required: &["name", "steps"],
            waits: false,
            run: |client, args| client.post("/scenarios", &args.body_without(&[])),
        },
        Tool {
            name: "delete_scenario",
            description: "Deletes a saved scenario.",
            properties: name_property("Name of the scenario"),
            required: &["name"],
            waits: false,
            run: |client, args| {
                client.delete(&format!("/scenarios/{}", args.text("name")))?;
                Ok(json!({"deleted": args.0["name"]}))
            },
        },
        Tool {
            name: "run_scenario",
            description: "Runs a saved scenario or the given steps and waits for the result. Look at status: only 'passed' is success; 'failed' names the step and its error. When still 'running' after wait_ms, continue with get_run.",
            properties: session_and(json!({
                "scenario": {"type": "string", "description": "Name of a saved scenario; give this or steps"},
                "steps": steps_property(),
                "name": {"type": "string", "description": "Label for a run of steps"},
                "wait_ms": {"type": "integer", "minimum": 0, "description": "30000 by default; 0 returns at once"},
            })),
            required: &["session_id"],
            waits: true,
            run: |client, args| {
                let wait = args.wait(30_000)?;
                let body = args.body_without(&["session_id", "wait_ms"]);
                let run = client.post(&args.session("/scenarios/run"), &body)?;
                follow(client, run["run_id"].as_str().unwrap_or_default(), wait)
            },
        },
        Tool {
            name: "get_run",
            description: "Shows how far a scenario run is, optionally waiting for its end.",
            properties: json!({
                "run_id": {"type": "string"},
                "wait_ms": {"type": "integer", "minimum": 0, "description": "0 by default"},
            }),
            required: &["run_id"],
            waits: true,
            run: |client, args| follow(client, &args.text("run_id"), args.wait(0)?),
        },
        Tool {
            name: "control_run",
            description: "Stops, pauses or resumes a scenario run.",
            properties: json!({
                "run_id": {"type": "string"},
                "action": {"type": "string", "enum": ["stop", "pause", "resume"]},
            }),
            required: &["run_id", "action"],
            waits: false,
            run: |client, args| {
                let path = format!("/runs/{}/{}", args.text("run_id"), args.text("action"));
                client.post(&path, &json!({}))
            },
        },
        Tool {
            name: "start_recording",
            description: "Starts turning the traffic of a session, by whichever client, into scenario steps.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.post(&args.session("/record/start"), &json!({})),
        },
        Tool {
            name: "get_recording",
            description: "Shows the steps recorded so far without stopping.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.get(&args.session("/record")),
        },
        Tool {
            name: "stop_recording",
            description: "Stops recording and returns the steps, ready for save_scenario or run_scenario.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.post(&args.session("/record/stop"), &json!({})),
        },
        Tool {
            name: "get_stats",
            description: "Returns message, byte, rejection and warning counts of a session.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: false,
            run: |client, args| client.get(&args.session("/stats")),
        },
        Tool {
            name: "export_log",
            description: "Returns the whole log of a session as CSV or JSON. This can be large; narrow it with after and filter.",
            properties: session_and(json!({
                "format": {"type": "string", "enum": ["csv", "json"]},
                "after": after_property(),
                "filter": filter_property(),
            })),
            required: &["session_id", "format"],
            waits: false,
            run: |client, args| {
                let query = args.query(&["format", "after", "filter"]);
                client.get(&args.session(&format!("/export{query}")))
            },
        },
    ]
}

fn get_frames(client: &Client, args: &Args) -> Result<Value> {
    let started = Instant::now();
    let wait = args.wait(0)?;
    let mut page = client.get(&args.session(&format!(
        "/frames{}",
        args.query(&["after", "filter", "limit"])
    )))?;
    let rest = args.query(&["filter", "limit"]);
    let rest = rest.replacen('?', "&", 1);
    let mut missed = page["missed"].as_u64().unwrap_or(0);
    loop {
        let found = page["frames"].as_array().is_some_and(|f| !f.is_empty());
        let all_read = page["cursor"].as_u64() >= page["last_seq"].as_u64();
        let ended = page["closed"] == true && all_read;
        if found || ended || started.elapsed() >= wait {
            page["missed"] = missed.into();
            return Ok(page);
        }
        if all_read {
            let left = wait.saturating_sub(started.elapsed());
            thread::sleep(left.min(Duration::from_millis(50)));
        }
        let cursor = page["cursor"].as_u64().unwrap_or(0);
        page = client.get(&args.session(&format!("/frames?after={cursor}{rest}")))?;
        missed += page["missed"].as_u64().unwrap_or(0);
    }
}

/// Waits in pieces, because the server answers after 30 seconds at the latest.
fn follow(client: &Client, run_id: &str, wait: Duration) -> Result<Value> {
    let started = Instant::now();
    loop {
        let left = wait.saturating_sub(started.elapsed());
        let piece = left.as_millis().min(20_000);
        let run = client.get(&format!("/runs/{run_id}?wait_ms={piece}"))?;
        let going = run["status"] == "running" || run["status"] == "paused";
        if !going || left.is_zero() {
            return Ok(run);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_consistent() {
        let tools = all();
        for (i, tool) in tools.iter().enumerate() {
            assert!(
                tools[..i].iter().all(|t| t.name != tool.name),
                "{}",
                tool.name
            );
            for name in tool.required {
                assert!(tool.properties.get(name).is_some(), "{} {name}", tool.name);
            }
            assert!(tool.description.ends_with('.'), "{}", tool.name);
        }
    }

    #[test]
    fn arguments_are_checked_before_anything_is_sent() {
        let client = Client::new("http://127.0.0.1:1", Some("t".into()));
        let tools = all();
        let run = |name: &str, args: Value| {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            let Value::Object(args) = args else { panic!() };
            let error = call(&client, tool, args).unwrap_err().0;
            (error["code"].clone(), error["field"].clone())
        };
        let invalid = json!("invalid_arguments");
        let unknown = run("get_frames", json!({"session_id":"s","filtr":"rx"}));
        assert_eq!(unknown, (invalid.clone(), json!("filtr")));
        let missing = run("dissect_frame", json!({"session_id":"s","seq":null}));
        assert_eq!(missing, (invalid.clone(), json!("seq")));
        let wait = run("get_run", json!({"run_id":"r","wait_ms":"soon"}));
        assert_eq!(wait, (invalid, json!("wait_ms")));
        assert_eq!(run("list_sessions", json!({})).0, "unreachable");
    }
}
