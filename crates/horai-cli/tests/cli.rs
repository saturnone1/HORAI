//! Every `horai` command against a real server.

mod common;

use common::{udp_echo, Server};
use serde_json::{json, Value};
use std::fs;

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
        "/../../legacy/samples/dds/DDSSim.xml"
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
