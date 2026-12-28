//! `horai mcp` as an agent uses it: JSON-RPC over the pipes of a child process.

mod common;

use common::{udp_echo, Server};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Lines, Write},
    process::{Child, ChildStdin, ChildStdout, Stdio},
};

struct Agent {
    process: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
    last_id: u64,
}

impl Agent {
    fn start(server: &Server) -> Self {
        let mut process = server
            .command()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: process.stdin.take(),
            output: BufReader::new(process.stdout.take().unwrap()).lines(),
            process,
            last_id: 0,
        }
    }

    fn write(&mut self, message: &Value) {
        writeln!(self.input.as_mut().unwrap(), "{message}").unwrap();
    }

    fn post(&mut self, method: &str, params: Value) -> u64 {
        self.last_id += 1;
        self.write(&json!({"jsonrpc":"2.0","id":self.last_id,"method":method,"params":params}));
        self.last_id
    }

    fn read(&mut self) -> Value {
        serde_json::from_str(&self.output.next().unwrap().unwrap()).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.post(method, params);
        let answer = self.read();
        assert_eq!(
            (&answer["jsonrpc"], &answer["id"]),
            (&json!("2.0"), &json!(id))
        );
        answer["result"].clone()
    }

    /// Whether the tool failed, and what it returned.
    fn tool(&mut self, name: &str, arguments: Value) -> (bool, Value) {
        let result = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        let content = &result["content"][0];
        assert_eq!(content["type"], "text");
        let text = content["text"].as_str().unwrap();
        let value = serde_json::from_str(text).unwrap_or_else(|_| text.into());
        (result["isError"].as_bool().unwrap(), value)
    }

    fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let (failed, value) = self.tool(name, arguments);
        assert!(!failed, "{name}: {value}");
        value
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
fn an_agent_tests_an_echo_service() {
    let server = Server::start("mcp");
    let echo = udp_echo();
    let mut agent = Agent::start(&server);

    let hello = agent.request(
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}),
    );
    assert_eq!(hello["protocolVersion"], "2025-06-18");
    assert_eq!(hello["serverInfo"]["name"], "horai");
    agent.write(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));

    let list = agent.request("tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
    for name in ["create_session", "send", "get_frames", "run_scenario"] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}");
    }

    let session = agent.ok(
        "create_session",
        json!({"transport":"udp","bind":"127.0.0.1:0","target":echo}),
    );
    let id = &session["id"];
    let sent = agent.ok("send", json!({"session_id":id,"text":"PING"}));
    let page = agent.ok(
        "get_frames",
        json!({"session_id":id,"after":sent["seq"],"filter":"rx","wait_ms":5000}),
    );
    let frame = &page["frames"][0];
    assert_eq!(frame["text"], "PING");
    let split = agent.ok("dissect_frame", json!({"session_id":id,"seq":frame["seq"]}));
    assert!(split["layers"].is_array());

    let steps = |pattern: &str| {
        json!([
            {"kind":"send","mode":"text","payload":"A"},
            {"kind":"expect","match":"text","pattern":pattern,"timeout":300},
        ])
    };
    agent.ok("start_recording", json!({"session_id":id}));
    let run = agent.ok("run_scenario", json!({"session_id":id,"steps":steps("A")}));
    assert_eq!(run["status"], "passed");
    let taped = agent.ok("stop_recording", json!({"session_id":id}));
    agent.ok(
        "save_scenario",
        json!({"name":"taped","steps":taped["steps"]}),
    );
    let run = agent.ok("run_scenario", json!({"session_id":id,"scenario":"taped"}));
    assert_eq!(run["status"], "passed");
    let run = agent.ok("run_scenario", json!({"session_id":id,"steps":steps("B")}));
    assert_eq!(run["status"], "failed");
    let again = agent.ok("get_run", json!({"run_id":run["run_id"]}));
    assert_eq!(again["steps"], run["steps"]);

    let runs = agent.ok("list_runs", json!({"session":id}));
    assert_eq!(runs["runs"][0]["run_id"], run["run_id"]);
    assert_eq!(runs["runs"].as_array().unwrap().len(), 3);
    assert_eq!(agent.ok("get_status", json!({}))["active_sessions"], 1);
    agent.ok("start_recording", json!({"session_id":id,"mode":"append"}));
    let repeated = json!({"session_id":id,"text":"R","repeat":3,"interval_ms":1});
    assert_eq!(agent.ok("send", repeated)["sent"], 3);
    let more = agent.ok("stop_recording", json!({"session_id":id}));
    assert_eq!(more["steps"][0], taped["steps"][0]);
    assert!(more["steps"].as_array().unwrap().len() > taped["steps"].as_array().unwrap().len());

    let csv = agent.ok("export_log", json!({"session_id":id,"format":"csv"}));
    assert!(csv.as_str().unwrap().contains("PING"));
    let (failed, error) = agent.tool("get_frames", json!({"session_id":id,"filter":"rx &&"}));
    assert!(failed && error["field"] == "filter", "{error}");
    agent.ok("close_session", json!({"session_id":id}));
    let (failed, error) = agent.tool("get_stats", json!({"session_id":id}));
    assert!(failed && error["code"] == "not_found", "{error}");

    // The process ends with its input.
    agent.input = None;
    assert!(agent.process.wait().unwrap().success());
}

#[test]
fn a_waiting_call_does_not_hold_up_others() {
    let server = Server::start("mcp-wait");
    let echo = udp_echo();
    let mut agent = Agent::start(&server);
    let session = agent.ok(
        "create_session",
        json!({"transport":"udp","bind":"127.0.0.1:0","target":echo}),
    );
    let id = &session["id"];
    let wait = json!({"session_id":id,"filter":"rx","wait_ms":20_000});
    let waiting = agent.post("tools/call", json!({"name":"get_frames","arguments":wait}));
    agent.ok("get_stats", json!({"session_id":id}));

    // What ends the wait is sent while it lasts.
    let message = json!({"session_id":id,"text":"now"});
    let sending = agent.post("tools/call", json!({"name":"send","arguments":message}));
    let mut answers = [agent.read(), agent.read()];
    answers.sort_by_key(|answer| answer["id"].as_u64());
    assert_eq!([&answers[0]["id"], &answers[1]["id"]], [waiting, sending]);
    let page = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(page.contains("now"), "{page}");
}

#[test]
fn mcp_environment_tools_get_and_set_profile() {
    let server = Server::start("mcp-env");
    let mut agent = Agent::start(&server);

    let initial = agent.ok("get_environment", json!({}));
    assert!(initial["profile"].is_object());
    assert!(initial["locked_fields"].is_array());

    let saved = agent.ok(
        "set_environment",
        json!({
            "preset": "kubernetes-headless",
            "k8s_namespace": "robotics",
            "dds_data_port": 7401
        }),
    );
    assert_eq!(saved["configured"], true);
    assert_eq!(saved["profile"]["mode"], "kubernetes");
    assert_eq!(saved["profile"]["network"]["k8s_namespace"], "robotics");
    assert_eq!(saved["profile"]["network"]["dds_data_port"], 7401);

    let ovs = agent.ok(
        "set_environment",
        json!({
            "preset": "kubernetes-multus-ovs",
            "k8s_multus_network": "horai-ovs-data",
            "interface": "net1",
            "mtu": 1450
        }),
    );
    assert_eq!(
        ovs["profile"]["network"]["k8s_multus_network"],
        "horai-ovs-data"
    );
    assert_eq!(ovs["profile"]["network"]["mtu"], 1450);
    assert_eq!(ovs["effective_mtu"], 1450);
    assert_eq!(ovs["safe_udp_payload"], 1422);

    agent.input = None;
    assert!(agent.process.wait().unwrap().success());
}

#[test]
fn a_cancelled_call_gets_no_answer_and_stops_what_it_started() {
    let server = Server::start("mcp-cancel");
    let echo = udp_echo();
    let mut agent = Agent::start(&server);
    let session = agent.ok(
        "create_session",
        json!({"transport":"udp","bind":"127.0.0.1:0","target":echo}),
    );
    let id = &session["id"];
    let cancel = |agent: &mut Agent, request: u64| {
        agent.write(&json!({"jsonrpc":"2.0","method":"notifications/cancelled",
            "params":{"requestId":request,"reason":"test"}}));
    };

    let steps = json!([{"kind":"delay","ms":60_000}]);
    let run = json!({"name":"run_scenario","arguments":{"session_id":id,"steps":steps,"wait_ms":60_000},
        "_meta":{"progressToken":"p1"}});
    let running = agent.post("tools/call", run);
    // Progress tells that it waits.
    let mut before = 0;
    for _ in 0..2 {
        let note = agent.read();
        assert_eq!(note["method"], "notifications/progress");
        assert_eq!(note["params"]["progressToken"], "p1");
        let progress = note["params"]["progress"].as_u64().unwrap();
        assert!(progress > before && note["params"]["total"] == 60_000);
        before = progress;
    }
    cancel(&mut agent, running);
    // The next answers are those of later requests; progress may still be on its way.
    let next = |agent: &mut Agent, name: &str, arguments: Value| {
        let asked = agent.post("tools/call", json!({"name":name,"arguments":arguments}));
        loop {
            let answer = agent.read();
            assert_ne!(answer["id"], running);
            if answer["id"] == asked {
                return answer["result"]["structuredContent"].clone();
            }
        }
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while next(&mut agent, "list_runs", json!({}))["runs"][0]["status"] != "stopped" {
        assert!(std::time::Instant::now() < end, "the run goes on");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let many = json!({"name":"send","arguments":
        {"session_id":id,"text":"x","repeat":1000,"interval_ms":50}});
    let sending = agent.post("tools/call", many);
    while next(&mut agent, "get_stats", json!({"session_id":id}))["tx"] == 0 {}
    cancel(&mut agent, sending);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let sent = next(&mut agent, "get_stats", json!({"session_id":id}))["tx"].clone();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let stats = next(&mut agent, "get_stats", json!({"session_id":id}));
    assert_eq!(stats["tx"], sent);

    // Too late or unknown: ignored, also for a later request with the same id.
    cancel(&mut agent, 999);
    agent.last_id = 998;
    agent.ok("get_frames", json!({"session_id":id,"wait_ms":10}));
    // Nobody waits for the cancelled calls at the end.
    agent.input = None;
    assert!(agent.process.wait().unwrap().success());
}

#[test]
fn resources_prompts_and_structured_results() {
    let server = Server::start("mcp-resources");
    let mut agent = Agent::start(&server);
    let session = agent.ok(
        "create_session",
        json!({"transport":"udp","bind":"127.0.0.1:0","target":"127.0.0.1:9"}),
    );
    let id = session["id"].as_str().unwrap();
    agent.ok(
        "save_scenario",
        json!({"name":"점검 1","proto":"udp","steps":[{"kind":"delay","ms":1}]}),
    );
    let read = |agent: &mut Agent, uri: &str| -> Value {
        let result = agent.request("resources/read", json!({"uri":uri}));
        assert_eq!(result["contents"][0]["uri"], uri);
        serde_json::from_str(result["contents"][0]["text"].as_str().unwrap()).unwrap()
    };
    let listed = agent.request("resources/list", json!({}));
    for resource in listed["resources"].as_array().unwrap() {
        read(&mut agent, resource["uri"].as_str().unwrap());
    }
    let both = read(&mut agent, "horai://capabilities");
    assert_eq!(both["client"]["version"], both["server"]["version"]);
    assert!(both["client"]["tools"].as_array().unwrap().len() > 30);
    for part in ["", "/frames", "/stats"] {
        read(&mut agent, &format!("horai://sessions/{id}{part}"));
    }
    for uri in [
        "horai://scenarios/점검 1",
        "horai://scenarios/%EC%A0%90%EA%B2%80%201",
    ] {
        assert_eq!(read(&mut agent, uri)["proto"], "udp");
    }
    for uri in [
        "horai://nope",
        "file:///etc/passwd",
        "horai://sessions/../status",
        "horai://sessions/x",
    ] {
        agent.post("resources/read", json!({"uri":uri}));
        assert_eq!(agent.read()["error"]["code"], -32002, "{uri}");
    }

    let prompts = agent.request("prompts/list", json!({}));
    for prompt in prompts["prompts"].as_array().unwrap() {
        let name = &prompt["arguments"][0]["name"];
        let args = json!({name.as_str().unwrap(): "abc"});
        let got = agent.request(
            "prompts/get",
            json!({"name":prompt["name"],"arguments":args}),
        );
        let text = got["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("abc") && !text.contains("{}"), "{text}");
        agent.post("prompts/get", json!({"name":prompt["name"]}));
        assert_eq!(agent.read()["error"]["code"], -32602);
    }

    // Results have the promised types.
    let list = agent.request("tools/list", json!({}));
    let schema = |name: &str| {
        let tools = list["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == name).unwrap()["outputSchema"].clone()
    };
    for (name, arguments) in [
        ("get_status", json!({})),
        ("get_health", json!({})),
        ("list_interfaces", json!({})),
        ("get_environment", json!({})),
        ("get_session", json!({"session_id":id})),
        ("send", json!({"session_id":id,"text":"x"})),
        ("get_frames", json!({"session_id":id})),
        ("get_stats", json!({"session_id":id})),
        ("build_packet", json!({"text":"x"})),
        ("compute_checksum", json!({"text":"x"})),
        ("list_samples", json!({})),
        ("get_recording", json!({"session_id":id})),
        ("get_run", json!({"run_id":"nope"})),
        ("run_scenario", json!({"session_id":id,"scenario":"점검 1"})),
        ("close_session", json!({"session_id":id})),
        ("close_session", json!({"session_id":id})),
    ] {
        let result = agent.request("tools/call", json!({"name":name,"arguments":arguments}));
        let content = result["structuredContent"].as_object().unwrap();
        let schema = schema(name);
        let known: Vec<_> = content
            .iter()
            .filter(|(field, _)| schema["properties"].get(field).is_some())
            .collect();
        assert!(!known.is_empty(), "{name}: {result}");
        for (field, value) in known {
            let kinds = &schema["properties"][field]["type"];
            let kind = match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "integer",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            let fits = kinds == kind || kinds.as_array().is_some_and(|k| k.contains(&json!(kind)));
            assert!(fits, "{name}.{field}: {value} is not {kinds}");
        }
    }
    let annotations = |name: &str| {
        let tools = list["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == name).unwrap()["annotations"].clone()
    };
    assert_eq!(annotations("get_frames")["readOnlyHint"], true);
    assert_eq!(annotations("delete_scenario")["destructiveHint"], true);
    assert_eq!(annotations("send")["openWorldHint"], true);
}

#[test]
fn null_clears_a_setting_and_locks_are_reported() {
    let server = Server::start_with(
        "mcp-lock",
        &["--addr", "127.0.0.1:0"],
        &[("HORAI_MTU", "1400")],
    );
    let mut agent = Agent::start(&server);
    let set = agent.ok("set_environment", json!({"interface":"eth5","mtu":1300}));
    assert_eq!(set["ignored_locked_fields"], json!(["network.mtu"]));
    assert!(set["warnings"][0].as_str().unwrap().contains("network.mtu"));
    let set = agent.ok("set_environment", json!({"interface":null}));
    assert!(set["profile"]["network"]["interface"].is_null());
    assert!(set.get("warnings").is_none());
    let reset = agent.ok("reset_environment", json!({"preset":"docker-ovs"}));
    assert_eq!(reset["profile"]["mode"], "docker");
}
