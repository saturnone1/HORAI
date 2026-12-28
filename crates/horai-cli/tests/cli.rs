//! Every `horai` command against a real server.

mod common;

use common::{udp_echo, Server};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
};

#[test]
fn a_session_from_creation_to_export() {
    let server = Server::start("session");
    let echo = udp_echo();

    assert!(server.ok(&["interfaces"]).contains("127.0.0.1"));
    assert!(server.json(&["interfaces"]).is_array());

    let create = ["session", "create", "--transport", "udp"];
    let ends = ["--bind", "127.0.0.1:0", "--target", &echo];
    let id = server.ok(&[&create[..], &ends[..]].concat());
    assert!(!id.is_empty() && !id.contains(char::is_whitespace), "{id}");
    assert!(server.ok(&["session", "list"]).contains(&id));
    assert_eq!(server.json(&["session", "get", &id])["state"], "active");

    assert_eq!(
        server.ok(&["send", &id, "--text", "PING"]),
        "sent #1 (4 bytes)"
    );
    let received = ["--filter", "rx", "--after", "1", "--wait-ms", "5000"];
    let page = server.json(&[&["frames", &id][..], &received[..]].concat());
    assert_eq!(page["frames"][0]["text"], "PING");

    let sent = server.json(&["send", &id, "--json", r#"{ "id": 7 }"#, "--req-id", "r7"]);
    assert_eq!((&sent["req_id"], &sent["size"]), (&json!("r7"), &json!(8)));
    server.ok(&[
        "send",
        &id,
        "--hex",
        "0a 1b",
        "--checksum",
        "sum8",
        "--to",
        &echo,
    ]);
    let blocks = r#"[{"kind":"ctrl","ctrl":"STX"},{"kind":"str","val":"-x"}]"#;
    server.ok(&["send", &id, "--blocks", blocks]);
    let sent = server.json(&["frames", &id, "--filter", "tx", "--limit", "10"]);
    let hex: Vec<_> = sent["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| &f["hex"])
        .collect();
    assert_eq!(
        hex[1..],
        ["7b 22 69 64 22 3a 37 7d", "0a 1b 25", "02 2d 78"]
    );
    let shown = server.ok(&["frames", &id, "--filter", "hex contains \"0a 1b\" && tx"]);
    assert!(
        shown.starts_with(char::is_numeric) && shown.lines().count() == 1,
        "{shown}"
    );
    assert!(!shown.contains('\u{1b}'), "{shown:?}");

    let layers = server.json(&["dissect", &id, "1"]);
    assert!(layers["layers"].as_array().unwrap().len() > 1);
    assert_eq!(server.json(&["stats", &id])["tx"], 4);

    let csv = server.ok(&["export", &id, "--format", "csv", "--filter", "tx"]);
    assert_eq!(csv.matches(",tx,udp,").count(), 4, "{csv}");
    let file = server.dir.join("log.json");
    let file = file.to_str().unwrap();
    assert_eq!(
        server.ok(&["export", &id, "--format", "json", "-o", file]),
        ""
    );
    let exported: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert!(exported.to_string().contains("PING"));

    server.ok(&["session", "close", &id, "--keep-log"]);
    assert!(server.ok(&["frames", &id, "--limit", "1"]).contains("PING"));
    server.ok(&["session", "close", &id]);
    assert_eq!(server.run(&["session", "get", &id]).status.code(), Some(1));
}

#[test]
fn scenarios_decide_the_exit_code() {
    let server = Server::start("scenario");
    let echo = udp_echo();
    let create = ["session", "create", "--transport", "udp"];
    let ends = ["--bind", "127.0.0.1:0", "--target", &echo];
    let id = server.ok(&[&create[..], &ends[..]].concat());
    let file = |name: &str, pattern: &str| {
        let path = server.dir.join(format!("{name}.json"));
        let steps = json!([
            {"kind": "send", "mode": "text", "payload": "PING"},
            {"kind": "expect", "match": "text", "pattern": pattern, "timeout": 300},
        ]);
        // With the byte order mark that Windows editors add.
        let text = format!("\u{feff}{}", json!({ "steps": steps }));
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let (good, bad) = (file("good", "PING"), file("bad", "PONG"));

    server.ok(&["record", "start", &id]);
    let output = server.ok(&["scenario", "run", &id, &good]);
    assert!(output.ends_with("passed: 2 passed, 0 failed"), "{output}");
    let recorded = server.ok(&["record", "stop", &id, "--save", "taped"]);
    let recorded: Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(recorded["steps"][0]["payload"], "PING");
    assert_eq!(
        server.json(&["scenario", "get", "taped"])["steps"],
        recorded["steps"]
    );

    let failed = server.run(&["--json", "scenario", "run", &id, &bad]);
    assert_eq!(failed.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(report["status"], "failed");
    assert_eq!(report["steps"][1]["status"], "failed");

    server.ok(&["scenario", "save", &good]);
    server.ok(&["scenario", "save", &bad, "--name", "wrong / 이름"]);
    let names = server.ok(&["scenario", "list"]);
    assert!(
        names.contains("good") && names.contains("wrong / 이름"),
        "{names}"
    );
    server.ok(&["scenario", "run", &id, "good"]);
    let failed = server.run(&["scenario", "run", &id, "wrong / 이름"]);
    assert_eq!(failed.status.code(), Some(1));
    server.ok(&["scenario", "delete", "wrong / 이름"]);
    let gone = server.run(&["scenario", "run", &id, "wrong / 이름"]);
    assert_eq!(gone.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&gone.stderr).starts_with("error: "));
}

#[test]
fn commands_without_a_session() {
    let server = Server::start("tools");
    let build = ["packet", "build", "--text", "123456789"];
    let built = server.ok(&[&build[..], &["--checksum", "crc16m"]].concat());
    assert_eq!(built, "31 32 33 34 35 36 37 38 39 37 4b");
    let sum = ["packet", "checksum", "--hex", "01 02"];
    assert_eq!(server.ok(&sum).lines().count(), 5);
    let one = server.ok(&[&sum[..], &["--algorithm", "sum8"]].concat());
    assert_eq!(one, "sum8\t03");
    assert_eq!(server.ok(&["filter", "rx && frame.len > 3"]), "valid");
    assert_eq!(server.run(&["filter", "rx &&"]).status.code(), Some(1));

    let xml = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/samples/robot_topics.xml"
    );
    let schema = server.json(&["dds", "schema", xml]);
    assert!(!schema["types"].as_array().unwrap().is_empty());
    let missing = server.run(&["dds", "schema", "no-such-file.xml"]);
    assert_eq!(missing.status.code(), Some(1));
}

#[test]
fn failures_are_told_apart() {
    let server = Server::start("failures");
    let code = |args: &[&str]| {
        let output = server.run(&[&["--json"], args].concat());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert!(output.stdout.is_empty());
        (
            output.status.code(),
            error["code"].as_str().unwrap().to_owned(),
        )
    };
    assert_eq!(code(&["stats", "nope"]), (Some(1), "not_found".into()));
    let wrong = code(&["--token", "wrong", "session", "list"]);
    assert_eq!(wrong, (Some(1), "unauthorized".into()));
    let nobody = code(&["--url", "http://127.0.0.1:1", "session", "list"]);
    assert_eq!(nobody, (Some(1), "unreachable".into()));
    let public = code(&["serve", "--addr", "0.0.0.0:0"]);
    assert_eq!(public, (Some(1), "io".into()));
    // Usage errors.
    assert_eq!(server.run(&["send", "s"]).status.code(), Some(2));
    assert_eq!(server.run(&["nonsense"]).status.code(), Some(2));
}

/// Splits a line of the help as a shell would, as far as the examples need it.
fn words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            None if c == ' ' => words.extend(word.take()),
            _ => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

fn udp_session(server: &Server) -> String {
    let echo = udp_echo();
    let create = ["session", "create", "--transport", "udp"];
    let ends = ["--bind", "127.0.0.1:0", "--target", &echo];
    server.ok(&[&create[..], &ends[..]].concat())
}

#[test]
fn the_examples_in_the_help_work() {
    let server = Server::start("help");
    let id = udp_session(&server);
    let mut count = 0;
    for command in [
        &["send"][..],
        &["packet", "build"],
        &["scenario", "save"],
        &["session", "create"],
    ] {
        let help = server.ok(&[command, &["--help"]].concat());
        if let Some((_, rest)) = help.split_once("echo.json:\n") {
            let end = rest.find("\n  }").unwrap() + 4;
            serde_json::from_str::<Value>(&rest[..end]).unwrap();
            fs::write(server.dir.join("echo.json"), &rest[..end]).unwrap();
        }
        let examples = help.lines().filter_map(|l| l.strip_prefix("  horai "));
        for example in examples {
            // These two need somebody else: a TCP server and an XML file.
            if example.contains("127.0.0.1:9000") || example.contains("app.xml") {
                continue;
            }
            let args: Vec<_> = words(&example.replace("$ID", &id));
            let output = server
                .command()
                .current_dir(&server.dir)
                .args(&args)
                .output();
            let output = output.unwrap();
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{example}: {errors}");
            count += 1;
        }
    }
    assert!(count >= 12, "{count}");
    let runs = server.json(&["scenario", "runs", "--session", &id]);
    assert_eq!(runs["runs"].as_array().unwrap().len(), 2);
}

#[test]
fn repeated_sends_stop_at_the_first_failure() {
    let server = Server::start("repeat");
    let id = udp_session(&server);
    let started = std::time::Instant::now();
    let repeat = ["--repeat", "4", "--interval-ms", "50", "--req-id", "r"];
    let send = ["send", &id, "--text", "x"];
    let result = server.json(&[&send[..], &repeat[..]].concat());
    assert!(started.elapsed().as_millis() >= 150);
    assert_eq!(
        (&result["requested"], &result["sent"]),
        (&json!(4), &json!(4))
    );
    assert_eq!(server.json(&["stats", &id])["tx"], 4);
    let shown = server.ok(&[&send[..], &["--repeat", "2"]].concat());
    assert!(shown.starts_with("sent 2 messages (#"), "{shown}");

    // Closed while it is sending.
    let args = [
        "send",
        &id,
        "--text",
        "x",
        "--repeat",
        "1000",
        "--interval-ms",
        "20",
    ];
    let mut command = server.command();
    command
        .args(["--json"])
        .args(args)
        .stderr(std::process::Stdio::piped());
    let sending = command.spawn().unwrap();
    while server.json(&["stats", &id])["tx"].as_u64() < Some(8) {}
    server.ok(&["session", "close", &id, "--keep-log"]);
    let output = sending.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "session_closed");
    let sent = error["details"]["sent"].as_u64().unwrap();
    assert!((2..1000).contains(&sent), "{error}");
    assert_eq!(
        server
            .run(&["send", &id, "--text", "x", "--interval-ms", "5"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn watch_follows_a_tcp_server_until_it_is_closed() {
    let server = Server::start("watch");
    let create = [
        "session",
        "create",
        "--transport",
        "tcp",
        "--role",
        "server",
    ];
    let id = server.ok(&[&create[..], &["--bind", "127.0.0.1:0"]].concat());
    let watch = |args: &[&str]| {
        let mut command = server.command();
        command.args(["watch", &id]).args(args);
        command
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let plain = watch(&[]);
    let mut json_lines = watch(&["--json", "--filter", "rx"]);
    let mut lines = BufReader::new(json_lines.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();

    let info = server.json(&["session", "get", &id]);
    let mut client = TcpStream::connect(info["local"].as_str().unwrap()).unwrap();
    // Printed as it happens, while the command is still running.
    assert_eq!(next()["status"]["state"], "connected");
    let peers = server.json(&["session", "get", &id])["peers"].clone();
    server.ok(&[
        "send",
        &id,
        "--text",
        "hello",
        "--to",
        peers[0].as_str().unwrap(),
    ]);
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "hello\n");
    client.write_all(b"\x1b[2Jback\n").unwrap();
    let frame = next();
    assert_eq!(
        (&frame["event"], &frame["dir"]),
        (&json!("frame"), &json!("rx"))
    );
    drop(client);
    assert_eq!(next()["status"]["state"], "disconnected");
    assert!(server.ok(&["session", "list"]).contains("active"));

    server.ok(&["session", "close", &id]);
    assert_eq!(next()["event"], "closed");
    assert!(json_lines.wait().unwrap().success());
    let output = plain.wait_with_output().unwrap();
    assert!(output.status.success());
    let shown = String::from_utf8(output.stdout).unwrap();
    let kinds: Vec<_> = shown
        .lines()
        .map(|l| l.split([' ', '\t']).nth(1).unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["connected", "tx", "rx", "disconnected", "closed"],
        "{shown}"
    );
    assert!(shown.contains("\\u{1b}[2Jback"), "{shown:?}");
    assert_eq!(server.run(&["watch", &id]).status.code(), Some(1));
}

/// Windows offers no way to send Ctrl+C to a single child process.
#[cfg(unix)]
#[test]
fn ctrl_c_ends_watch_without_an_error() {
    let server = Server::start("ctrl-c");
    let id = udp_session(&server);
    server.ok(&["send", &id, "--text", "x"]);
    let mut command = server.command();
    command
        .args(["watch", &id])
        .stdout(std::process::Stdio::piped());
    let mut watch = command.spawn().unwrap();
    let mut lines = BufReader::new(watch.stdout.take().unwrap()).lines();
    assert!(lines.next().unwrap().unwrap().contains("tx"));
    std::thread::sleep(std::time::Duration::from_millis(300));
    let pid = watch.id().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status();
    assert!(sent.unwrap().success());
    assert_eq!(watch.wait().unwrap().code(), Some(0));
}

#[test]
fn status_and_the_new_session_options() {
    let server = Server::start("options");
    let id = udp_session(&server);
    assert_eq!(server.json(&["status"])["active_sessions"], 1);
    assert!(server.ok(&["status"]).contains("DDS backend: "));

    server.ok(&["record", "start", &id]);
    server.ok(&["send", &id, "--text", "one"]);
    server.ok(&["record", "stop", &id]);
    server.ok(&["record", "start", &id, "--mode", "append"]);
    server.ok(&["send", &id, "--text", "two"]);
    let recorded = server.ok(&["record", "stop", &id]);
    assert!(
        recorded.contains("one") && recorded.contains("two"),
        "{recorded}"
    );
    server.ok(&["record", "start", &id, "--mode", "new"]);
    let recorded = server.ok(&["record", "stop", &id]);
    assert!(!recorded.contains("one"), "{recorded}");

    let udp = [
        "session",
        "create",
        "--transport",
        "udp",
        "--target",
        "127.0.0.1:9",
    ];
    let groups = [
        "--bind",
        "0.0.0.0:0",
        "--multicast",
        "239.255.1.2,239.255.1.3",
    ];
    let info = server.json(&[&udp[..], &groups[..]].concat());
    assert_eq!(
        info["profile"]["multicast"],
        json!(["239.255.1.2", "239.255.1.3"])
    );

    let xml = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/samples/robot_topics.xml"
    );
    let dds = [
        "session",
        "create",
        "--transport",
        "dds",
        "--participant",
        "P",
    ];
    let ends = [
        "--writer",
        "W",
        "--reader",
        "",
        "--xml-file",
        xml,
        "--qos",
        "Lib::None",
    ];
    // The file arrived: what is refused is the profile, which it does not have.
    let refused = server.run(&[&dds[..], &ends[..]].concat());
    assert_eq!(refused.status.code(), Some(1));
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(
        error.contains("no single QoS profile 'Lib::None'"),
        "{error}"
    );
}

/// Two participants with equal writer and reader names, in different processes. The last domain
/// and the last participant belong to neither side.
const TWINS: &str = r#"<dds>
  <types>
    <struct name="Ping"><member name="n" type="int32"/></struct>
    <struct name="Pong"><member name="text" type="string" stringMaxLength="32"/></struct>
  </types>
  <qos_library name="Q"><qos_profile name="Late"><datawriter_qos>
    <reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability>
    <durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability>
  </datawriter_qos></qos_profile></qos_library>
  <domain_library name="D">
    <domain name="Main" domain_id="49">
      <topic name="Ping" register_type_ref="Ping"/><topic name="Pong" register_type_ref="Pong"/>
    </domain>
    <domain name="Other" domain_id="50"><topic name="Ping" register_type_ref="Pong"/></domain>
  </domain_library>
  <domain_participant_library name="App">
    <domain_participant name="A" domain_ref="D::Main">
      <publisher name="P"><data_writer name="W" topic_ref="Ping"><datawriter_qos base_name="Q::Late"/></data_writer></publisher>
      <subscriber name="S"><data_reader name="R" topic_ref="Pong"><datareader_qos base_name="Q::Late"/></data_reader></subscriber>
    </domain_participant>
    <domain_participant name="B" domain_ref="D::Main">
      <publisher name="P"><data_writer name="W" topic_ref="Pong"><datawriter_qos base_name="Q::Late"/></data_writer></publisher>
      <subscriber name="S"><data_reader name="R" topic_ref="Ping"><datareader_qos base_name="Q::Late"/></data_reader></subscriber>
    </domain_participant>
  </domain_participant_library>
</dds>"#;

#[test]
fn dds_between_processes_with_equal_names_in_two_participants() {
    let (a, b) = (Server::start("dds-a"), Server::start("dds-b"));
    let open = |server: &Server, participant: &str, more: &[&str]| {
        let file = server.dir.join("twins.xml");
        fs::write(&file, TWINS).unwrap();
        let file = file.to_str().unwrap().to_owned();
        let names = ["--writer", "P::W", "--reader", "S::R"];
        let create = ["session", "create", "--transport", "dds"];
        let from = ["--xml-file", &file, "--participant", participant];
        server.run(&[&create[..], &from, &names, more].concat())
    };
    let id = |output: std::process::Output| {
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let received = |server: &Server, id: &str| {
        let args = ["frames", id, "--filter", "rx", "--wait-ms", "15000"];
        let page = server.json(&args);
        let text = page["frames"][0]["text"].as_str().unwrap_or("null");
        serde_json::from_str::<Value>(text).unwrap()
    };
    // Also with a QoS override, which goes through another XML.
    for more in [&[][..], &["--qos", "Q::Late"]] {
        let (on_a, on_b) = (id(open(&a, "App::A", more)), id(open(&b, "App::B", more)));
        a.ok(&["send", &on_a, "--json", r#"{"n":7}"#]);
        assert_eq!(received(&b, &on_b), json!({"n": 7}), "{more:?}");
        b.ok(&["send", &on_b, "--json", r#"{"text":"back"}"#]);
        assert_eq!(received(&a, &on_a), json!({"text": "back"}), "{more:?}");
        a.ok(&["session", "close", &on_a]);
        b.ok(&["session", "close", &on_b]);

        let refused = open(&a, "App::Node", more);
        assert_eq!(refused.status.code(), Some(1));
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(error.contains("App::A, App::B"), "{error}");
    }
}

#[test]
fn samples_and_dds_documents_on_the_command_line() {
    let server = Server::start("samples");
    assert_eq!(server.ok(&["sample", "list"]).lines().count(), 8);
    let started = server.ok(&["sample", "start", "udp-multicast"]);
    assert_eq!(started.lines().count(), 3, "{started}");
    assert!(server
        .ok(&["sample", "list"])
        .contains("udp-multicast\trunning"));
    assert_eq!(server.ok(&["sample", "stop", "udp-multicast"]), "stopped");
    assert_eq!(
        server.ok(&["sample", "stop", "udp-multicast"]),
        "was not running"
    );

    let samples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/samples/");
    let (topics, qos) = (
        format!("{samples}robot_topics.xml"),
        format!("{samples}robot_qos.xml"),
    );
    let found = server.ok(&["dds", "documents", &topics, &qos]);
    assert!(found.contains("topic\tRobotState"), "{found}");
    assert!(found.contains("qos\tRobotQos::Reliable"), "{found}");

    let create = [
        "session",
        "create",
        "--transport",
        "dds",
        "--local-only",
        "--domain",
        "95",
    ];
    let from = [
        "--document",
        &topics,
        "--document",
        &qos,
        "--topic",
        "RobotOrder=publish",
    ];
    let id = server.ok(&[&create[..], &from[..]].concat());
    let order =
        r#"{"order_number":1,"mode":"PARKED","destination":{"x_m":1,"y_m":2,"heading_deg":0}}"#;
    server.ok(&["send", &id, "--json", order, "--to", "RobotOrder"]);
    assert!(server.ok(&["session", "list"]).contains("RobotOrder"));
}

#[test]
fn env_get_and_set_cli_subcommands_work() {
    let server = Server::start("env-cli");
    let initial = server.json(&["env", "get"]);
    assert!(initial["profile"].is_object());
    assert!(initial["locked_fields"].is_array());

    let updated = server.json(&[
        "env",
        "set",
        "--preset",
        "docker-bridge",
        "--dds-data-port",
        "7401",
    ]);
    assert_eq!(updated["configured"], true);
    assert_eq!(updated["profile"]["mode"], "docker");
    assert_eq!(updated["profile"]["environment"], "docker");
    assert_eq!(updated["profile"]["network"]["dds_data_port"], 7401);

    let line = server.ok(&["env", "get"]);
    assert!(line.contains("mode=docker"), "{line}");
    assert!(line.contains("env=docker"), "{line}");

    // OVS + overlay MTU via CLI
    let ovs = server.json(&[
        "env",
        "set",
        "--preset",
        "docker-ovs",
        "--docker-network",
        "ovs",
        "--interface",
        "eth1",
        "--mtu",
        "1450",
    ]);
    assert_eq!(ovs["profile"]["network"]["docker_network_mode"], "ovs");
    assert_eq!(ovs["profile"]["network"]["mtu"], 1450);
    assert_eq!(ovs["effective_mtu"], 1450);

    // K8s Multus + net1 via CLI
    let multus = server.json(&[
        "env",
        "set",
        "--preset",
        "kubernetes-multus-ovs",
        "--k8s-multus-network",
        "horai-ovs-data",
        "--interface",
        "net1",
    ]);
    assert_eq!(
        multus["profile"]["network"]["k8s_multus_network"],
        "horai-ovs-data"
    );
    assert_eq!(multus["profile"]["network"]["interface"], "net1");
    let multus_line = server.ok(&["env", "get"]);
    assert!(
        multus_line.contains("multus=horai-ovs-data"),
        "{multus_line}"
    );
    assert!(multus_line.contains("mtu=1450"), "{multus_line}");
}
