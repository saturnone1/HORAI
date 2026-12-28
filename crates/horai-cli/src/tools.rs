//! Everything a client can ask for, as one table. MCP publishes it as it is; the command line
//! translates its arguments into the same calls.

use crate::client::{encode, Client, Error, Result};
use serde_json::{json, Map, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

/// How often a waiting call looks whether it is still wanted.
const TICK: Duration = Duration::from_millis(50);

/// Who waits for a call: hears how far it is and can give up on it.
pub trait Caller {
    fn cancelled(&self) -> bool {
        false
    }
    /// `done` grows with every report.
    fn progress(&self, _done: u64, _total: u64, _message: &str) {}
}

/// Waits for the answer, however long it takes.
pub struct Patient;

impl Caller for Patient {}

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the arguments by name.
    properties: Value,
    required: &'static [&'static str],
    /// Whether a call with these arguments may take long.
    pub waits: fn(&Value) -> bool,
    run: fn(&Client, &Args<'_>) -> Result<Value>,
}

pub struct Args<'a>(Map<String, Value>, &'a dyn Caller);

impl Args<'_> {
    fn still_wanted(&self) -> Result<()> {
        if self.1.cancelled() {
            return Err(Error::new("cancelled", "the caller cancelled this request"));
        }
        Ok(())
    }

    /// Sleeps, but not longer than the caller waits.
    fn pause(&self, time: Duration) -> Result<()> {
        let end = Instant::now() + time;
        loop {
            self.still_wanted()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(TICK));
        }
    }

    fn waited(&self, started: Instant, wait: Duration, message: &str) {
        let total = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        let done = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.1.progress(done.min(total), total, message);
    }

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
        self.number("wait_ms", default_ms, 0, u64::MAX)
            .map(Duration::from_millis)
    }

    fn number(&self, name: &str, default: u64, min: u64, max: u64) -> Result<u64> {
        let value = self.0.get(name).map_or(Some(default), Value::as_u64);
        value.filter(|n| (min..=max).contains(n)).ok_or_else(|| {
            let message = if max == u64::MAX {
                format!("{name} must be a whole number")
            } else {
                format!("{name} must be a whole number from {min} to {max}")
            };
            Error::argument(name, message)
        })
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

/// Runs a tool. Arguments that are null count as absent, except where null is a value, and
/// unknown ones are refused: ignoring a misspelled filter would silently give a wrong answer.
pub fn call(
    client: &Client,
    tool: &Tool,
    mut args: Map<String, Value>,
    caller: &dyn Caller,
) -> Result<Value> {
    if tool.name != "set_environment" {
        args.retain(|_, value| !value.is_null());
    }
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
    (tool.run)(client, &Args(args, caller))
}

/// A wrong number must not send for days.
pub const MAX_REPEAT: u64 = 100_000;
pub const MAX_INTERVAL_MS: u64 = 60_000;

fn given(args: &Value, name: &str) -> bool {
    args.get(name).is_some_and(|value| !value.is_null())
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

fn proto_property() -> Value {
    json!({"type": "string", "enum": ["tcp", "udp", "dds"], "description": "Protocol the steps are for; the browser UI lists the scenario there"})
}

fn documents_property(description: &str) -> Value {
    json!({
        "type": "array",
        "items": {"type": "object", "properties": {
            "name": {"type": "string", "description": "File name; its extension tells the format"},
            "content": {"type": "string", "description": "Text of the document; without it a file on the server is used"}
        }, "required": ["name"], "additionalProperties": false},
        "description": description,
    })
}

fn topics_property() -> Value {
    json!({
        "type": "array",
        "items": {"type": "object", "properties": {
            "topic": {"type": "string"},
            "direction": {"type": "string", "enum": ["publish", "subscribe", "both"], "default": "both"},
            "type": {"type": "string", "description": "Only for a topic the documents do not define"},
            "qos": {"type": "string", "description": "Library::Profile for both directions. Without it the documents decide, else the DDS default; empty means the DDS default"},
            "publish_qos": {"type": "string", "description": "Instead of qos, for publishing"},
            "subscribe_qos": {"type": "string", "description": "Instead of qos, for subscribing"}
        }, "required": ["topic"], "additionalProperties": false},
        "description": "dds: the topics to use, instead of participant, writer and reader",
    })
}

fn network_property() -> Value {
    json!({
        "type": "object",
        "description": "dds: network settings. What is left out comes from the environment profile (get_environment); null means the DDS default instead",
        "properties": {
            "interface": {"type": ["string", "null"], "description": "Name or IPv4 address of the adapter"},
            "advertised_address": {"type": ["string", "null"], "description": "IPv4 address or host name told to peers"},
            "multicast_enabled": {"type": ["boolean", "null"], "description": "Discovery by multicast"},
            "multicast_group": {"type": ["string", "null"]},
            "unicast_peers": {"type": "array", "items": {"type": "string"}, "description": "host:port of peers to look for"},
            "discovery_port": {"type": ["integer", "null"], "minimum": 0, "maximum": 65535, "description": "0 picks a free one"},
            "data_port": {"type": ["integer", "null"], "minimum": 0, "maximum": 65535, "description": "0 picks a free one"},
            "mtu": {"type": ["integer", "null"], "minimum": 576, "maximum": 9000}
        },
        "additionalProperties": false,
    })
}

/// `{"type": ..}` for a setting that null resets.
fn optional(kind: &str, more: Value) -> Value {
    with(json!({"type": [kind, "null"]}), more)
}

fn name_property(what: &str) -> Value {
    json!({"name": {"type": "string", "description": what}})
}

fn steps_property() -> Value {
    json!({
        "type": "array",
        "description": "Ordered scenario steps. A send is confirmed before continuing; expect consumes through its match; loop repeats preceding steps.",
        "items": {"oneOf": [
            {"type": "object", "properties": {
                "kind": {"const": "send"}, "mode": {"type": "string", "enum": ["text", "json", "hex"], "default": "text"},
                "payload": {"type": "string"}, "to": {"type": "string", "default": ""},
                "checksum": {"type": "string", "enum": ["sum8", "sum16", "xor", "crc16m", "crc16c"]},
                "repeat": {"type": "integer", "minimum": 0}, "interval_ms": {"type": "integer", "minimum": 0}
            }, "required": ["kind", "payload"], "additionalProperties": false},
            {"type": "object", "properties": {"kind": {"const": "delay"}, "ms": {"type": "integer", "minimum": 0}}, "required": ["kind", "ms"], "additionalProperties": false},
            {"type": "object", "properties": {
                "kind": {"const": "expect"}, "match": {"type": "string", "enum": ["text", "hex"], "default": "text"},
                "pattern": {"type": "string"}, "timeout": {"type": "integer", "minimum": 0, "default": 1500},
                "from": {"type": "string"}, "topic": {"type": "string"}
            }, "required": ["kind"], "additionalProperties": false},
            {"type": "object", "properties": {
                "kind": {"const": "loop"}, "count": {"type": "integer", "minimum": 0},
                "steps": {"type": "integer", "minimum": 0}, "interval_ms": {"type": "integer", "minimum": 0}
            }, "required": ["kind", "count"], "additionalProperties": false}
        ]}
    })
}

pub fn all() -> Vec<Tool> {
    vec![
        Tool {
            name: "get_status",
            description: "Shows the version of the server and of this client, its DDS backend (rtps or connext), its capabilities and the number of active sessions. When same_version is false, look at capabilities before relying on a newer function.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| {
                let mut status = client.get("/status")?;
                let own = env!("CARGO_PKG_VERSION");
                status["client_version"] = own.into();
                status["same_version"] = (status["version"] == own).into();
                Ok(status)
            },
        },
        Tool {
            name: "get_health",
            description: "Checks the server liveness endpoint and returns its version and environment summary.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get_root("/healthz"),
        },
        Tool {
            name: "get_firewall",
            description: "Shows whether the host firewall allows inbound TCP and UDP traffic.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/firewall"),
        },
        Tool {
            name: "list_interfaces",
            description: "Lists the network interfaces of the host with their broadcast addresses, for the bind address or interface of a session.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/interfaces"),
        },
        Tool {
            name: "get_environment",
            description: "Shows the active connection mode, target environment, network profile, locked environment override fields, and built-in presets.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/environment"),
        },
        Tool {
            name: "set_environment",
            description: "Changes the given fields of the connection mode and environment network profile, or of a named preset, in one step: all or, on an error, none. New sessions use it. null resets an optional field. Fields that HORAI_* variables of the server lock keep their value; ignored_locked_fields and warnings name them.",
            properties: json!({
                "preset": {"type": "string", "description": "Optional built-in preset ID to start from (e.g. linux-local, windows-lan, docker-bridge, docker-host, docker-ovs, docker-macvlan, kubernetes-headless, kubernetes-multus-ovs)"},
                "mode": {"type": "string", "enum": ["local", "lan", "docker", "kubernetes", "custom"]},
                "environment": {"type": "string", "enum": ["linux", "windows", "macos", "docker", "kubernetes"]},
                "transport": {"type": "string", "enum": ["tcp", "udp", "dds"]},
                "bind_host": {"type": "string"},
                "bind_port": {"type": "integer", "minimum": 0, "maximum": 65535},
                "target_host": {"type": "string"},
                "target_port": {"type": "integer", "minimum": 1, "maximum": 65535},
                "interface": optional("string", json!({})),
                "advertised_address": optional("string", json!({})),
                "multicast_enabled": {"type": "boolean"},
                "multicast_group": optional("string", json!({})),
                "unicast_peers": optional("array", json!({"items": {"type": "string"}})),
                "dds_domain": {"type": "integer", "minimum": 0, "maximum": 232},
                "dds_discovery": {"type": "string", "enum": ["auto", "local_only", "multicast", "unicast"]},
                "dds_data_port": optional("integer", json!({"minimum": 0, "maximum": 65535})),
                "docker_network_mode": optional("string", json!({"enum": ["bridge", "host", "ovs", "macvlan", null]})),
                "k8s_namespace": optional("string", json!({})),
                "k8s_service_dns": optional("string", json!({})),
                "k8s_pod_ip": optional("string", json!({})),
                "k8s_multus_network": optional("string", json!({"description": "Kubernetes Multus NetworkAttachmentDefinition name (e.g. horai-ovs-data or ns/horai-ovs-data)"})),
                "mtu": optional("integer", json!({"minimum": 576, "maximum": 9000, "description": "Path/overlay MTU in bytes (e.g. 1450 for VXLAN/Geneve/OVS, 1500 standard, 9000 jumbo)"})),
                "clear_fields": {"type": "array", "items": {"type": "string"}, "description": "Optional network fields to reset, the same as giving them as null"},
            }),
            required: &[],
            waits: |_| false,
            run: set_environment,
        },
        Tool {
            name: "reset_environment",
            description: "Resets the stored environment to automatic defaults or to a named preset.",
            properties: json!({"preset": {"type": "string"}}),
            required: &[],
            waits: |_| false,
            run: |client, args| client.post("/environment/reset", &args.body_without(&[])),
        },
        Tool {
            name: "create_session",
            description: "Opens a TCP client or server, UDP or DDS session and returns it with its id. It runs on the server until it is closed; the browser UI and other clients see it too.",
            properties: json!({
                "transport": {"type": "string", "enum": ["tcp", "udp", "dds"]},
                "role": {"type": "string", "enum": ["client", "server"], "description": "tcp: client by default. A server accepts clients on bind, and what it sends without a destination goes to all of them"},
                "target": {"type": "string", "description": "tcp client, udp: remote ip:port"},
                "bind": {"type": "string", "description": "Local ip:port. Required for udp and a tcp server, where port 0 picks a free one; optional for a tcp client"},
                "framing": {"type": "string", "enum": ["lf", "crlf", "raw", "len2be", "len4be"], "description": "tcp: how messages are separated, lf by default"},
                "multicast": {"type": "array", "items": {"type": "string"}, "description": "udp: IPv4 groups to join, such as [\"239.1.2.3\"]. Bind to 0.0.0.0 and the port of the group"},
                "interface": {"type": "string", "description": "udp: name or IPv4 address of the adapter for multicast, from list_interfaces. Without it the one of the environment profile is used, except on loopback"},
                "broadcast": {"type": "boolean", "description": "udp: allow broadcast targets, such as the broadcast address of an adapter from list_interfaces. Several sessions can then receive on the same port"},
                "documents": documents_property("dds with topics: the QoS and topic documents (DDS XML, IDL or .msg)"),
                "topics": topics_property(),
                "domain": {"type": "integer", "minimum": 0, "maximum": 232, "description": "dds with topics: domain ID; by default the one of the first topic"},
                "local_only": {"type": "boolean", "description": "dds with topics: use the loopback adapter only. Without it a saved environment profile with dds_discovery local_only decides"},
                "network": network_property(),
                "xml": {"type": "string", "description": "dds without topics: name of an .xml, .idl or .msg file on the server; give this or xml_content"},
                "xml_content": {"type": "string", "description": "dds: the XML or IDL itself, when the server has no such file"},
                "qos": {"type": "string", "description": "dds: QoS profile of the XML, as Library::Profile, for the writer and the reader instead of their own"},
                "participant": {"type": "string", "description": "dds: Library::Participant"},
                "writer": {"type": "string", "description": "dds: Publisher::Writer, or empty"},
                "reader": {"type": "string", "description": "dds: Subscriber::Reader, or empty"},
            }),
            required: &["transport"],
            waits: |_| false,
            run: |client, args| client.post("/sessions", &args.body_without(&[])),
        },
        Tool {
            name: "list_sessions",
            description: "Lists all sessions, including ended ones whose log is still readable.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/sessions"),
        },
        Tool {
            name: "get_session",
            description: "Shows the profile, local address, state, statistics and log range of a session.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| client.get(&args.session("")),
        },
        Tool {
            name: "close_session",
            description: "Closes a session and frees its port. Its log is deleted unless keep_log is true. Closing a session that is not there succeeds with already_closed.",
            properties: session_and(json!({"keep_log": {"type": "boolean"}})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| {
                let closed = client.delete(&args.session(&args.query(&["keep_log"])));
                closed.or_else(|error| {
                    // Only the server knows sessions, so a retry must not look like a failure.
                    let gone = error.0["message"].as_str().unwrap_or_default();
                    if error.0["code"] == "not_found" && gone.starts_with("no such session") {
                        let id = &args.0["session_id"];
                        return Ok(json!({"id": id, "state": "closed", "already_closed": true}));
                    }
                    Err(error)
                })
            },
        },
        Tool {
            name: "send",
            description: "Sends one message, given as exactly one of text, json, hex or blocks. Succeeds only when the session sent it and returns its sequence number; a refused message is an error with code 'rejected'. To read the answer, call get_frames with after set to that number. With repeat it sends that many times, stops at the first failure, and returns requested, sent, first_seq and last_seq; an error then has these in details.",
            properties: session_and(with(
                payload_properties(),
                json!({
                    "to": {"type": "string", "description": "udp: ip:port to use instead of the target. tcp server: one of the peers get_session lists, instead of all. dds with several published topics: the topic"},
                    "req_id": {"type": "string", "description": "Your id for this message, returned with the outcome. With repeat, -1, -2 and so on are added"},
                    "repeat": {"type": "integer", "minimum": 1, "maximum": MAX_REPEAT, "description": "Send this many times. close_session ends it early"},
                    "interval_ms": {"type": "integer", "minimum": 0, "maximum": MAX_INTERVAL_MS, "description": "With repeat: time from one send to the next, 0 by default"},
                }),
            )),
            required: &["session_id"],
            waits: |args| given(args, "repeat"),
            run: send,
        },
        Tool {
            name: "get_frames",
            description: "Returns sent, received and refused messages in order. Continue with after set to the returned cursor. With wait_ms it waits until at least one matches. With all it returns everything up to now at once, which can be large.",
            properties: session_and(json!({
                "after": after_property(),
                "filter": filter_property(),
                "limit": {"type": "integer", "minimum": 0, "maximum": 1000, "description": "100 by default"},
                "wait_ms": {"type": "integer", "minimum": 0, "description": "0 by default"},
                "all": {"type": "boolean", "description": "Everything up to now instead of one page; not with limit"},
            })),
            required: &["session_id"],
            waits: |args| given(args, "wait_ms") || args["all"] == true,
            run: get_frames,
        },
        Tool {
            name: "dissect_frame",
            description: "Splits one message into named fields with byte offsets. IP, TCP and UDP headers are reconstructed and marked synthetic.",
            properties: session_and(json!({"seq": {"type": "integer", "minimum": 1}})),
            required: &["session_id", "seq"],
            waits: |_| false,
            run: |client, args| {
                client.get(&args.session(&format!("/frames/{}/dissection", args.text("seq"))))
            },
        },
        Tool {
            name: "check_filter",
            description: "Checks a display filter without a session. An error tells the position.",
            properties: json!({"filter": filter_property()}),
            required: &["filter"],
            waits: |_| false,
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
            waits: |_| false,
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
            waits: |_| false,
            run: |client, args| client.post("/packets/checksum", &args.body_without(&[])),
        },
        Tool {
            name: "get_dds_schema",
            description: "Describes a DDS schema (XML, IDL or ROS .msg): types with fields and a sample message, topics, writers, readers and QoS. Give either the name of a file on the server or its text.",
            properties: json!({
                "file": {"type": "string", "description": "Name of an .xml, .idl or .msg file on the server"},
                "xml": {"type": "string", "description": "Text of the schema"},
                "source": {"type": "string", "description": "Name for the text; its extension tells the format, and it names the type of a .msg"},
                "participant": {"type": "string", "description": "Library::Participant whose writer it is and whose domain counts"},
                "writer": {"type": "string", "description": "Publisher::Writer whose type to describe first"},
            }),
            required: &[],
            waits: |_| false,
            run: |client, args| match (args.has("file"), args.0.get("xml")) {
                (true, None) => client.get(&format!("/dds/schema{}", args.query(&["file", "participant", "writer"]))),
                (false, Some(Value::String(xml))) => {
                    let path = format!("/dds/schema{}", args.query(&["source", "participant", "writer"]));
                    client.request("POST", &path, Some(xml.clone()))
                }
                _ => Err(Error::argument("file", "give either file or xml, as text")),
            },
        },
        Tool {
            name: "read_dds_documents",
            description: "Reads QoS and topic documents together: domains, participants, topics with types, QoS profiles with their effective policies, and problems with their place. Use it before create_session with topics.",
            properties: json!({
                "documents": documents_property("As for create_session"),
            }),
            required: &["documents"],
            waits: |_| false,
            run: |client, args| client.post("/dds/documents", &args.body_without(&[])),
        },
        Tool {
            name: "get_topics",
            description: "Shows the topics of a DDS session that was opened with topics: the QoS in use, and the types with a sample to start from.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| client.get(&args.session("/topics")),
        },
        Tool {
            name: "list_samples",
            description: "Lists the built-in samples for TCP, UDP and DDS, what each shows, the scenario steps to try on it, and which run.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/samples"),
        },
        Tool {
            name: "start_sample",
            description: "Opens both ends of a sample on the server's computer and starts its traffic, on the loopback adapter only. Read the sessions it returns with get_frames.",
            properties: json!({
                "id": {"type": "string", "description": "From list_samples"},
                "partner_only": {"type": "boolean", "description": "Start only the other side; the answer has the profile to open the first side with create_session"},
            }),
            required: &["id"],
            waits: |_| false,
            run: |client, args| {
                let path = format!("/samples/{}/start", args.text("id"));
                client.post(&(path + &args.query(&["partner_only"])), &json!({}))
            },
        },
        Tool {
            name: "stop_sample",
            description: "Stops a sample and closes its sessions.",
            properties: json!({"id": {"type": "string", "description": "From list_samples"}}),
            required: &["id"],
            waits: |_| false,
            run: |client, args| {
                client.post(&format!("/samples/{}/stop", args.text("id")), &json!({}))
            },
        },
        Tool {
            name: "list_scenarios",
            description: "Lists the saved scenarios with their steps.",
            properties: json!({}),
            required: &[],
            waits: |_| false,
            run: |client, _| client.get("/scenarios"),
        },
        Tool {
            name: "get_scenario",
            description: "Returns one saved scenario.",
            properties: name_property("Name of the scenario"),
            required: &["name"],
            waits: |_| false,
            run: |client, args| client.get(&format!("/scenarios/{}", args.text("name"))),
        },
        Tool {
            name: "save_scenario",
            description: "Saves a scenario, replacing one with the same name.",
            properties: with(
                name_property("1 to 100 characters"),
                json!({"steps": steps_property(), "proto": proto_property()}),
            ),
            required: &["name", "steps"],
            waits: |_| false,
            run: |client, args| client.post("/scenarios", &args.body_without(&[])),
        },
        Tool {
            name: "delete_scenario",
            description: "Deletes a saved scenario.",
            properties: name_property("Name of the scenario"),
            required: &["name"],
            waits: |_| false,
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
                "proto": proto_property(),
                "wait_ms": {"type": "integer", "minimum": 0, "description": "30000 by default; 0 returns at once. Cancelling the request while it waits stops the run"},
            })),
            required: &["session_id"],
            waits: |_| true,
            run: |client, args| {
                let wait = args.wait(30_000)?;
                let body = args.body_without(&["session_id", "wait_ms"]);
                let run = client.post(&args.session("/scenarios/run"), &body)?;
                let id = run["run_id"].as_str().unwrap_or_default();
                follow(client, args, id, wait).inspect_err(|error| {
                    // Nobody would know the id of the run that goes on.
                    if error.0["code"] == "cancelled" {
                        let _ = client.post(&format!("/runs/{id}/stop"), &json!({}));
                    }
                })
            },
        },
        Tool {
            name: "list_runs",
            description: "Lists running and past scenario runs, newest first: status, counts and the error of a failed step. The server keeps the last 100 until it is restarted. get_run shows the steps.",
            properties: json!({"session": {"type": "string", "description": "Only runs on this session"}}),
            required: &[],
            waits: |_| false,
            run: |client, args| client.get(&format!("/runs{}", args.query(&["session"]))),
        },
        Tool {
            name: "get_run",
            description: "Shows how far a scenario run is, optionally waiting for its end.",
            properties: json!({
                "run_id": {"type": "string"},
                "wait_ms": {"type": "integer", "minimum": 0, "description": "0 by default"},
            }),
            required: &["run_id"],
            waits: |args| given(args, "wait_ms"),
            run: |client, args| follow(client, args, &args.text("run_id"), args.wait(0)?),
        },
        Tool {
            name: "control_run",
            description: "Stops, pauses or resumes a scenario run.",
            properties: json!({
                "run_id": {"type": "string"},
                "action": {"type": "string", "enum": ["stop", "pause", "resume"]},
            }),
            required: &["run_id", "action"],
            waits: |_| false,
            run: |client, args| {
                let path = format!("/runs/{}/{}", args.text("run_id"), args.text("action"));
                client.post(&path, &json!({}))
            },
        },
        Tool {
            name: "start_recording",
            description: "Starts turning the traffic of a session, by whichever client, into scenario steps. The default mode new begins an empty recording; append continues the last one of the session and returns its steps.",
            properties: session_and(json!({"mode": {"type": "string", "enum": ["new", "append"]}})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| {
                let path = format!("/record/start{}", args.query(&["mode"]));
                client.post(&args.session(&path), &json!({}))
            },
        },
        Tool {
            name: "get_recording",
            description: "Shows the steps recorded so far without stopping.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| client.get(&args.session("/record")),
        },
        Tool {
            name: "stop_recording",
            description: "Stops recording and returns the steps and the proto, ready for save_scenario or run_scenario.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| client.post(&args.session("/record/stop"), &json!({})),
        },
        Tool {
            name: "get_stats",
            description: "Returns message, byte, rejection and warning counts of a session.",
            properties: session_and(json!({})),
            required: &["session_id"],
            waits: |_| false,
            run: |client, args| client.get(&args.session("/stats")),
        },
        Tool {
            name: "export_log",
            description: "Returns the whole log of a session as CSV or JSON. This can be large; narrow it with after and filter.",
            properties: session_and(json!({
                "format": {"type": "string", "enum": ["csv", "json"]},
                "bom": {"type": "boolean", "description": "csv: start with a byte order mark, which Excel needs to read UTF-8"},
                "after": after_property(),
                "filter": filter_property(),
            })),
            required: &["session_id", "format"],
            waits: |_| false,
            run: |client, args| {
                let query = args.query(&["format", "after", "filter", "bom"]);
                client.get(&args.session(&format!("/export{query}")))
            },
        },
    ]
}

fn send(client: &Client, args: &Args<'_>) -> Result<Value> {
    let path = args.session("/send");
    let mut body = args.body_without(&["session_id", "repeat", "interval_ms"]);
    if !args.has("repeat") {
        if args.has("interval_ms") {
            return Err(Error::argument("interval_ms", "interval_ms needs repeat"));
        }
        return client.post(&path, &body);
    }
    let repeat = args.number("repeat", 1, 1, MAX_REPEAT)?;
    let interval = args.number("interval_ms", 0, 0, MAX_INTERVAL_MS)?;
    let interval = Duration::from_millis(interval);
    let req_id = body["req_id"].as_str().map(str::to_owned);
    let mut progress = json!({"requested": repeat, "sent": 0, "first_seq": null, "last_seq": null});
    for n in 1..=repeat {
        let started = Instant::now();
        if let Some(req_id) = &req_id {
            body["req_id"] = format!("{req_id}-{n}").into();
        }
        match client.post(&path, &body) {
            Ok(ack) => {
                if n == 1 {
                    progress["first_seq"] = ack["seq"].clone();
                }
                progress["last_seq"] = ack["seq"].clone();
                progress["sent"] = n.into();
            }
            Err(mut error) => {
                // Next to what the server said about the message that failed.
                if !error.0["details"].is_object() {
                    error.0["details"] = json!({});
                }
                for name in ["requested", "sent", "first_seq", "last_seq"] {
                    error.0["details"][name] = progress[name].clone();
                }
                return Err(error);
            }
        }
        args.1.progress(n, repeat, "messages sent");
        if n < repeat {
            args.pause(interval.saturating_sub(started.elapsed()))?;
        }
    }
    Ok(progress)
}

fn get_frames(client: &Client, args: &Args<'_>) -> Result<Value> {
    let started = Instant::now();
    let wait = args.wait(0)?;
    let all = args.0.get("all") == Some(&Value::Bool(true));
    if all && args.has("limit") {
        return Err(Error::argument("limit", "give either all or limit"));
    }
    let limit = if all {
        "&limit=1000".to_owned()
    } else {
        String::new()
    };
    let rest = args.query(&["filter", "limit"]).replacen('?', "&", 1) + &limit;
    let after = if args.has("after") {
        args.text("after")
    } else {
        "0".to_owned()
    };
    let read = |after: &str| client.get(&args.session(&format!("/frames?after={after}{rest}")));
    let mut page = read(&after)?;
    let mut missed = page["missed"].as_u64().unwrap_or(0);
    let mut frames = Vec::new();
    // What arrives while reading belongs to the next call, else this one might never end.
    let mut end = None;
    loop {
        if let Some(found) = page["frames"].as_array_mut() {
            frames.append(found);
        }
        let all_read = page["cursor"].as_u64() >= page["last_seq"].as_u64();
        let ended = page["closed"] == true && all_read;
        let enough = if all && !frames.is_empty() {
            let end = *end.get_or_insert(page["last_seq"].as_u64());
            page["cursor"].as_u64() >= end
        } else {
            !frames.is_empty()
        };
        // Without a wait, `all` still has to look through the whole log.
        let over = started.elapsed() >= wait && (all_read || !all);
        if enough || ended || over {
            page["missed"] = missed.into();
            page["frames"] = frames.into();
            return Ok(page);
        }
        args.still_wanted()?;
        if all_read {
            args.waited(started, wait, "waiting for a message");
            args.pause(wait.saturating_sub(started.elapsed()).min(TICK))?;
        }
        page = read(&page["cursor"].as_u64().unwrap_or(0).to_string())?;
        missed += page["missed"].as_u64().unwrap_or(0);
    }
}

fn set_environment(client: &Client, args: &Args<'_>) -> Result<Value> {
    let mut state = client.patch("/environment", &args.body_without(&[]))?;
    let ignored = state["ignored_locked_fields"].as_array();
    let warnings: Vec<_> = ignored
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|field| {
            format!("{field} is locked by a HORAI_* variable of the server and keeps its value")
        })
        .collect();
    if !warnings.is_empty() {
        state["warnings"] = warnings.into();
    }
    Ok(state)
}

/// Waits in pieces, to notice when the caller gives up.
fn follow(client: &Client, args: &Args<'_>, run_id: &str, wait: Duration) -> Result<Value> {
    let started = Instant::now();
    loop {
        args.still_wanted()?;
        let left = wait.saturating_sub(started.elapsed());
        let piece = left.min(client.patience()).as_millis();
        let run = client.get(&format!("/runs/{run_id}?wait_ms={piece}"))?;
        let going = run["status"] == "running" || run["status"] == "paused";
        if !going || left.is_zero() {
            return Ok(run);
        }
        let steps = run["steps"].as_array().map_or(0, Vec::len);
        let message = format!("{} of {steps} steps passed", run["passed"]);
        args.waited(started, wait, &message);
    }
}

/// What an agent should know before it calls a tool, as MCP tool annotations.
pub fn annotations(name: &str) -> Value {
    // Reads only, and nothing outside of HORAI.
    let read_only = [
        "get_", "list_", "check_", "compute_", "build_", "dissect_", "read_", "export_",
    ]
    .iter()
    .any(|start| name.starts_with(start));
    // Loses something that was there: a log, a scenario, settings.
    let destructive = [
        "close_session",
        "stop_sample",
        "delete_scenario",
        "save_scenario",
        "set_environment",
        "reset_environment",
        "start_recording",
    ]
    .contains(&name);
    let idempotent = read_only
        || [
            "close_session",
            "start_sample",
            "stop_sample",
            "save_scenario",
            "set_environment",
            "reset_environment",
            "control_run",
        ]
        .contains(&name);
    // Talks to other programs over the network.
    let open_world = ["create_session", "send", "run_scenario"].contains(&name);
    json!({
        "title": title(name),
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
    })
}

/// `get_dds_schema` as "Get DDS schema".
pub fn title(name: &str) -> String {
    let words = name.replace('_', " ").replace("dds", "DDS");
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// JSON Schema of `structuredContent`. Results that are no object are under `result`, and an
/// error has `code`, `message`, `field` and `retryable`; so nothing is required.
pub fn output_schema(name: &str) -> Value {
    const SESSION: &str = "id:string state:string profile:object local:string? peers:array? created_millis:integer last_seq:integer stats:object error:string?";
    const RUN: &str = "run_id:string name:string proto:string session:string status:string started_millis:integer elapsed_ms:integer passed:integer failed:integer steps:array";
    const ENVIRONMENT: &str = "configured:boolean detected_os:string detected_env:string profile:object env_overrides:array locked_fields:array ignored_locked_fields:array warnings:array resolved_interface_ip:string? effective_mtu:integer safe_udp_payload:integer presets:array";
    let fields = match name {
        "get_status" => "version:string api_version:integer client_version:string same_version:boolean started_millis:integer dds_backend:string active_sessions:integer transports:array capabilities:array environment:object?",
        "get_health" => "status:string version:string environment:object?",
        "get_environment" | "set_environment" | "reset_environment" => ENVIRONMENT,
        "create_session" | "get_session" => SESSION,
        "close_session" => "id:string state:string already_closed:boolean",
        "list_sessions" => "sessions:array",
        "send" => "req_id:string seq:integer size:integer requested:integer sent:integer first_seq:integer? last_seq:integer?",
        "get_frames" => "frames:array cursor:integer last_seq:integer missed:integer closed:boolean",
        "dissect_frame" => "layers:array",
        "check_filter" => "valid:boolean",
        "compute_checksum" => "size:integer checksums:array",
        "build_packet" => "hex:string text:string size:integer",
        "get_dds_schema" => "types:array",
        "read_dds_documents" => "topics:array qos_profiles:array problems:array",
        "get_topics" => "domain:integer local_only:boolean topics:array types:array enums:array",
        "list_samples" => "samples:array",
        "start_sample" => "id:string sessions:array",
        "stop_sample" => "stopped:boolean",
        "list_scenarios" => "scenarios:array",
        "get_scenario" | "save_scenario" => "name:string proto:string steps:array",
        "delete_scenario" => "deleted:string",
        "run_scenario" | "get_run" | "control_run" => RUN,
        "list_runs" => "runs:array",
        "start_recording" | "get_recording" | "stop_recording" => {
            "recording:boolean proto:string steps:array missed:integer"
        }
        "get_stats" => "state:string created_millis:integer last_seq:integer tx:integer rx:integer",
        "list_interfaces" => "result:array",
        _ => "",
    };
    let mut properties = json!({
        "code": {"type": "string", "description": "Only of an error"},
        "message": {"type": "string", "description": "Only of an error"},
        "field": {"type": ["string", "null"], "description": "Only of an error: the argument to correct"},
        "retryable": {"type": "boolean", "description": "Only of an error"},
    });
    for field in fields.split_whitespace() {
        let (name, kind) = field.split_once(':').unwrap_or((field, "object"));
        properties[name] = match kind.strip_suffix('?') {
            Some(kind) => json!({"type": [kind, "null"]}),
            None => json!({"type": kind}),
        };
    }
    json!({"type": "object", "properties": properties, "additionalProperties": true})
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
            let error = call(&client, tool, args, &Patient).unwrap_err().0;
            (error["code"].clone(), error["field"].clone())
        };
        let invalid = json!("invalid_arguments");
        let unknown = run("get_frames", json!({"session_id":"s","filtr":"rx"}));
        assert_eq!(unknown, (invalid.clone(), json!("filtr")));
        let missing = run("dissect_frame", json!({"session_id":"s","seq":null}));
        assert_eq!(missing, (invalid.clone(), json!("seq")));
        let wait = run("get_run", json!({"run_id":"r","wait_ms":"soon"}));
        assert_eq!(wait, (invalid.clone(), json!("wait_ms")));
        for (args, field) in [
            (json!({"session_id":"s","text":"a","repeat":0}), "repeat"),
            (
                json!({"session_id":"s","text":"a","interval_ms":5}),
                "interval_ms",
            ),
            (
                json!({"session_id":"s","text":"a","repeat":2,"interval_ms":60_001}),
                "interval_ms",
            ),
        ] {
            assert_eq!(run("send", args), (invalid.clone(), json!(field)));
        }
        assert_eq!(run("list_sessions", json!({})).0, "unreachable");
    }
}
