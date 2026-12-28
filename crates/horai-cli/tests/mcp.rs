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
