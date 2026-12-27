//! Drives the server only through `/api/v1`, the way a script or an AI agent does.

use serde_json::{json, Value};
use sf_app::manager::{ManagerConfig, SessionManager};
use sf_web::{app, Api};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    thread,
    time::Duration,
};

const TOKEN: &str = "test-token";

/// A running server and the plain HTTP client for it.
struct Server {
    address: SocketAddr,
    _runtime: tokio::runtime::Runtime,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
}

fn serve(api: Api) -> Server {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap();
    let router = app(address, Some(TOKEN.into()), api);
    runtime.spawn(async move { axum::serve(listener, router).await });
    Server {
        address,
        _runtime: runtime,
    }
}

impl Server {
    fn start() -> Self {
        serve(Api::new(None))
    }

    /// Sends a request with exactly these headers and returns the reading side.
    fn raw(&self, method: &str, path: &str, headers: &str, body: &str) -> BufReader<TcpStream> {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\n{headers}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        // The server may answer and close before it has read an oversized body.
        let _ = stream.write_all(request.as_bytes());
        BufReader::new(stream)
    }

    fn headers(&self) -> String {
        format!(
            "Host: {}\r\nAuthorization: Bearer {TOKEN}\r\n",
            self.address
        )
    }

    fn with_headers(&self, method: &str, path: &str, headers: &str, body: &str) -> Reply {
        let mut text = String::new();
        self.raw(method, path, headers, body)
            .read_to_string(&mut text)
            .unwrap();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap();
        let chunked = head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked");
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_owned(),
            body: if chunked {
                dechunk(rest)
            } else {
                rest.to_owned()
            },
        }
    }

    fn call(&self, method: &str, path: &str, body: &str) -> Reply {
        self.with_headers(method, &format!("/api/v1{path}"), &self.headers(), body)
    }

    /// Expects success.
    fn get(&self, path: &str) -> Value {
        let reply = self.call("GET", path, "");
        assert_eq!(reply.status, 200, "{path}: {}", reply.body);
        reply.json()
    }

    fn post(&self, path: &str, body: Value) -> Value {
        let reply = self.call("POST", path, &body.to_string());
        assert!((200..300).contains(&reply.status), "{path}: {}", reply.body);
        reply.json()
    }

    /// Expects an error in the common format and returns its status and code.
    fn error(&self, method: &str, path: &str, body: &str) -> (u16, String, Value) {
        let reply = self.call(method, path, body);
        let error = reply.json();
        assert!(error["message"].is_string(), "{error}");
        assert!(error["retryable"].is_boolean(), "{error}");
        assert!(error.get("field").is_some(), "{error}");
        (
            reply.status,
            error["code"].as_str().unwrap().to_owned(),
            error,
        )
    }

    fn udp_session(&self, target: SocketAddr) -> String {
        let info = self.post(
            "/sessions",
            json!({"transport":"udp","bind":"127.0.0.1:0","target":target}),
        );
        assert_eq!(info["state"], "active");
        info["id"].as_str().unwrap().to_owned()
    }

    fn events(&self, path: &str, last_event_id: Option<u64>) -> Events {
        let mut headers = self.headers();
        if let Some(id) = last_event_id {
            headers += &format!("Last-Event-ID: {id}\r\n");
        }
        let reader = self.raw("GET", &format!("/api/v1{path}"), &headers, "");
        Events(reader)
    }
}

fn dechunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let size = usize::from_str_radix(size, 16).unwrap();
        out += &tail[..size];
        rest = tail[size..].trim_start_matches("\r\n");
        if size == 0 {
            break;
        }
    }
    out
}

/// Server-sent events of one response.
struct Events(BufReader<TcpStream>);

impl Events {
    /// The next `(event, id, data)`, or `None` at the end of the stream.
    fn next(&mut self) -> Option<(String, Option<u64>, Value)> {
        let (mut kind, mut id) = (String::new(), None);
        loop {
            let mut line = String::new();
            if self.0.read_line(&mut line).unwrap() == 0 {
                return None;
            }
            // Chunk sizes and response headers match none of these.
            if let Some(value) = line.strip_prefix("event: ") {
                kind = value.trim().to_owned();
            } else if let Some(value) = line.strip_prefix("id: ") {
                id = value.trim().parse().ok();
            } else if let Some(value) = line.strip_prefix("data: ") {
                // Field order is not fixed, so read on to the blank line.
                let data = serde_json::from_str(value).unwrap();
                loop {
                    let mut line = String::new();
                    self.0.read_line(&mut line).unwrap();
                    if let Some(value) = line.strip_prefix("event: ") {
                        kind = value.trim().to_owned();
                    } else if let Some(value) = line.strip_prefix("id: ") {
                        id = value.trim().parse().ok();
                    } else if line.trim().is_empty() {
                        return Some((kind, id, data));
                    }
                }
            }
        }
    }

    fn frame(&mut self) -> Value {
        let (kind, id, data) = self.next().expect("the stream ended");
        assert_eq!((kind.as_str(), id), ("frame", data["seq"].as_u64()));
        data
    }
}

fn udp_echo() -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    thread::spawn(move || {
        let mut buf = [0; 65_536];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let _ = socket.send_to(&buf[..n], from);
        }
    });
    address
}

fn silent() -> UdpSocket {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    peer
}

/// Everything in one go: what an agent needs from start to end, without a browser.
#[test]
fn an_agent_controls_everything_over_http() {
    let server = Server::start();

    // Network cards
    let interfaces = server.get("/interfaces");
    let loopback = |i: &Value| i["ip"] == "127.0.0.1";
    assert!(interfaces.as_array().unwrap().iter().any(loopback));

    // Session
    let id = server.udp_session(udp_echo());
    let at = |rest: &str| format!("/sessions/{id}{rest}");
    assert_eq!(server.get("/sessions")["sessions"][0]["id"], id.as_str());
    let mut events = server.events(&at("/events"), None);

    // Packet builder and checksums
    let blocks = json!([
        {"kind":"ctrl","ctrl":"STX"},
        {"kind":"int","intType":"u16be","val":"1","label":"MsgId"},
        {"kind":"str","val":"SIG","label":"Body"},
    ]);
    let packet = server.post(
        "/packets/build",
        json!({"blocks":blocks,"checksum":"crc16m"}),
    );
    let plain = "02 00 01 53 49 47";
    let sums = server.post("/packets/checksum", json!({ "hex": plain }));
    assert_eq!(sums["checksums"].as_array().unwrap().len(), 5);
    let one = server.post(
        "/packets/checksum",
        json!({"blocks":blocks,"algorithm":"crc16m"}),
    );
    let crc = one["checksums"][0]["hex"].as_str().unwrap();
    assert_eq!(packet["hex"], format!("{plain} {crc}"));
    assert_eq!(packet["spans"][3]["name"], "CRC16-Modbus");

    // Send, acknowledged under the id the agent chose
    let ack = server.post(
        &at("/send"),
        json!({"blocks":blocks,"checksum":"crc16m","req_id":"r1"}),
    );
    assert_eq!(
        ack,
        json!({"req_id":"r1","seq":1,"count":1,"size":8,"to":null})
    );
    let (status, code, error) = server.error(
        "POST",
        &at("/send"),
        r#"{"text":"x","to":"nowhere","req_id":"r2"}"#,
    );
    assert_eq!((status, code.as_str()), (422, "rejected"));
    assert_eq!(error["details"]["req_id"], "r2");

    // Live events
    let mut dirs = vec![];
    for _ in 0..3 {
        let frame = events.frame();
        dirs.push(frame["dir"].as_str().unwrap().to_owned());
    }
    dirs.sort();
    assert_eq!(dirs, ["err", "rx", "tx"]);

    // Frames and filter
    let all = server.get(&at("/frames"));
    assert_eq!(all["frames"].as_array().unwrap().len(), 3);
    assert_eq!((&all["cursor"], &all["last_seq"]), (&json!(3), &json!(3)));
    let found = server.get(&at("/frames?filter=rx%20%26%26%20payload%20contains%20sig"));
    assert_eq!(found["frames"].as_array().unwrap().len(), 1);
    let rx = &found["frames"][0];
    assert_eq!(rx["hex"], packet["hex"]);
    let page = server.get(&at("/frames?after=1&limit=1"));
    assert_eq!(page["frames"][0]["seq"], 2);
    assert_eq!(page["cursor"], 2);

    // Dissection, with reconstructed headers marked as such
    let dissection = server.get(&at("/frames/1/dissection"));
    assert_eq!(dissection["synthetic"], true);
    assert_eq!(dissection["layers"][1]["synthetic"], true);
    assert_eq!(dissection["layers"][3]["synthetic"], false);
    assert_eq!(dissection["layers"][3]["children"][1]["name"], "MsgId");
    assert_eq!(dissection["payload"], json!({"offset":28,"len":8}));
    assert!(dissection["notes"][0]
        .as_str()
        .unwrap()
        .contains("합성 헤더"));

    // DDS schema from XML text
    let xml =
        r#"<dds><types><struct name="T"><member name="id" type="uint16"/></struct></types></dds>"#;
    let reply = server.call("POST", "/dds/schema?source=mine", xml);
    assert_eq!(reply.status, 200, "{}", reply.body);
    let schema = reply.json();
    assert_eq!(schema["source"], "mine");
    assert_eq!(schema["types"][0]["sample"], json!({"id":0}));

    // Scenario, recorded while it runs
    assert_eq!(
        server.post(&at("/record/start"), json!({}))["recording"],
        true
    );
    let steps = json!([
        {"kind":"send","mode":"hex","payload":"ff 02","checksum":"crc16m"},
        {"kind":"delay","ms":300},
        {"kind":"expect","match":"hex","pattern":"ff02","timeout":100},
    ]);
    server.post("/scenarios", json!({"name":"점검 1","steps":steps}));
    let run = server.post(&at("/scenarios/run"), json!({"scenario":"점검 1"}));
    let run_path = format!("/runs/{}", run["run_id"].as_str().unwrap());
    let run = server.get(&format!("{run_path}?wait_ms=20000"));
    // The answer came during the delay and still counts (D5).
    assert_eq!(
        (&run["status"], &run["passed"]),
        (&json!("passed"), &json!(3))
    );
    assert_eq!(server.get(&at("/record"))["steps"][0]["kind"], "send");
    let recording = server.post(&at("/record/stop"), json!({}));
    assert_eq!(recording["recording"], false);
    // What went out is recorded with its checksum inside, not to be attached again (D4).
    let sent = &recording["steps"][0];
    assert_eq!(sent["payload"].as_str().unwrap().len(), "ff 02 00 00".len());
    assert!(sent.get("checksum").is_none());
    let replay = server.post(&at("/scenarios/run"), json!({"steps":recording["steps"]}));
    let replay = server.get(&format!(
        "/runs/{}?wait_ms=20000",
        replay["run_id"].as_str().unwrap()
    ));
    assert_eq!(replay["status"], "passed", "{replay}");
    let hex = |found: &Value| found["frames"][0]["hex"].clone();
    let first = server.get(&at("/frames?after=3&filter=tx&limit=1"));
    let after = first["cursor"].as_u64().unwrap();
    let second = server.get(&at(&format!("/frames?after={after}&filter=tx&limit=1")));
    assert_eq!(hex(&first), hex(&second));

    // A refused command fails the run (D3).
    let run = server.post(
        &at("/scenarios/run"),
        json!({"steps":[{"kind":"send","payload":"x","to":"bad"},{"kind":"delay","ms":1}]}),
    );
    let run = server.get(&format!(
        "/runs/{}?wait_ms=20000",
        run["run_id"].as_str().unwrap()
    ));
    assert_eq!(run["status"], "failed");
    assert_eq!(run["steps"][0]["status"], "failed");
    assert_eq!(run["steps"][1]["status"], "skipped");

    // Statistics and export
    let stats = server.get(&at("/stats"));
    assert_eq!(
        (&stats["tx"], &stats["rx"], &stats["rejected"]),
        (&json!(3), &json!(3), &json!(2))
    );
    let csv = server.call("GET", &at("/export?format=csv"), "");
    assert!(csv.head.contains("attachment"));
    let lines: Vec<_> = csv.body.lines().collect();
    assert_eq!(lines.len(), 1 + 8, "{}", csv.body);
    assert!(lines[0].starts_with("seq,time,dir,"));
    assert!(lines[1].contains(packet["hex"].as_str().unwrap()));
    let exported = server.get(&at("/export?format=json&filter=tx"));
    assert_eq!(exported.as_array().unwrap().len(), 3);

    // The end reaches everyone who listens.
    let closed = server.call("DELETE", &at(""), "").json();
    assert_eq!(closed["state"], "closed");
    let mut last = None;
    while let Some((kind, ..)) = events.next() {
        last = Some(kind);
    }
    assert_eq!(last.as_deref(), Some("closed"));
    assert_eq!(server.error("GET", &at(""), "").0, 404);
    assert_eq!(server.get("/sessions"), json!({"sessions":[]}));
}

#[test]
fn tcp_sessions_work_and_a_lost_peer_ends_them() {
    let server = Server::start();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let info = server.post(
        "/sessions",
        json!({"transport":"tcp","target":listener.local_addr().unwrap()}),
    );
    let id = info["id"].as_str().unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    let mut events = server.events(&format!("/sessions/{id}/events?filter=rx"), None);
    server.post(
        &format!("/sessions/{id}/send"),
        json!({"json":"{ \"b\": 1, \"a\": \"x y\" }"}),
    );
    let mut line = String::new();
    BufReader::new(peer.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "{\"b\":1,\"a\":\"x y\"}\n");
    // The delimiter cannot be part of a message.
    let (_, code, _) = server.error(
        "POST",
        &format!("/sessions/{id}/send"),
        r#"{"text":"a\nb"}"#,
    );
    assert_eq!(code, "rejected");
    peer.write_all(b"hello\n").unwrap();
    let frame = loop {
        let (kind, _, data) = events.next().unwrap();
        if kind == "frame" {
            break data;
        }
    };
    assert_eq!(
        (&frame["text"], &frame["dir"]),
        (&json!("hello"), &json!("rx"))
    );
    drop(peer);
    let end = loop {
        let (kind, _, data) = events.next().unwrap();
        if kind == "closed" {
            break data;
        }
    };
    assert!(end["reason"].is_string());
    // The log stays, but nothing can be sent.
    let (status, code, _) = server.error(
        "POST",
        &format!("/sessions/{id}/send"),
        r#"{"text":"late"}"#,
    );
    assert_eq!((status, code.as_str()), (409, "session_closed"));
    let frames = server.get(&format!("/sessions/{id}/frames?filter=rx"));
    assert_eq!(frames["frames"][0]["text"], "hello");
}

#[test]
fn clients_share_a_session_and_resume_where_they_stopped() {
    let server = Server::start();
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    let path = format!("/sessions/{id}/events");
    let send = |text: &str| server.post(&format!("/sessions/{id}/send"), json!({ "text": text }));

    let mut one = server.events(&path, None);
    let mut two = server.events(&format!("{path}?filter=payload%20contains%20b"), None);
    send("a1");
    send("b2");
    assert_eq!(one.frame()["text"], "a1");
    assert_eq!(one.frame()["text"], "b2");
    assert_eq!(two.frame()["text"], "b2");
    drop(one);
    send("c3");
    // The header of a reconnecting browser wins over the address it was opened with.
    let mut resumed = server.events(&format!("{path}?after=0"), Some(2));
    assert_eq!(resumed.frame()["text"], "c3");

    // Ending it with the log kept: readable, and a finished reader is told not to come back.
    let closed = server.call("DELETE", &format!("/sessions/{id}?keep_log=true"), "");
    assert_eq!(closed.json()["state"], "closed");
    assert_eq!(resumed.next().unwrap().0, "closed");
    assert!(resumed.next().is_none());
    let reply = server.with_headers(
        "GET",
        &format!("/api/v1{path}"),
        &format!("{}Last-Event-ID: 4\r\n", server.headers()),
        "",
    );
    assert_eq!(reply.status, 204);
    let mut replay = server.events(&path, None);
    assert_eq!(replay.frame()["text"], "a1");
    assert_eq!(
        server.get(&format!("/sessions/{id}/frames/1/dissection"))["seq"],
        1
    );
}

#[test]
fn many_senders_at_once_all_get_their_own_answer() {
    const SENDERS: usize = 16;
    const EACH: usize = 25;
    let server = Server::start();
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    let path = format!("/sessions/{id}/send");
    thread::scope(|scope| {
        for sender in 0..SENDERS {
            let (server, path) = (&server, &path);
            scope.spawn(move || {
                for n in 0..EACH {
                    let req_id = format!("{sender}-{n}");
                    let ack = server.post(path, json!({"text":req_id,"req_id":req_id}));
                    assert_eq!(ack["req_id"], req_id);
                }
            });
        }
    });
    let stats = server.get(&format!("/sessions/{id}/stats"));
    assert_eq!(stats["tx"], SENDERS * EACH);
}

#[test]
fn large_messages_and_bodies() {
    let server = Server::start();
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    let path = format!("/sessions/{id}/send");
    let payload: Vec<u8> = (0..65_507u32).map(|n| n as u8).collect();
    let hex: Vec<String> = payload.iter().map(|b| format!("0x{b:02x}")).collect();
    let ack = server.post(&path, json!({"hex":hex.join(", ")}));
    assert_eq!(ack["size"], 65_507);
    let mut received = vec![0; 65_536];
    let (n, _) = peer.recv_from(&mut received).unwrap();
    assert_eq!(&received[..n], payload);

    let body = json!({"text":"x".repeat(65_508)}).to_string();
    assert_eq!(server.error("POST", &path, &body).1, "rejected");
    assert_eq!(server.post(&path, json!({"text":"ok"}))["count"], 2);
}

#[test]
fn a_slow_reader_is_told_what_it_missed() {
    let manager = SessionManager::new(ManagerConfig {
        max_records: 4,
        max_sessions: 1,
        ..ManagerConfig::default()
    });
    let server = serve(Api::with_manager(None, manager));
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    for n in 0..10 {
        server.post(
            &format!("/sessions/{id}/send"),
            json!({"text":n.to_string()}),
        );
    }
    let mut events = server.events(&format!("/sessions/{id}/events"), Some(2));
    let (kind, id_, data) = events.next().unwrap();
    assert_eq!(
        (kind.as_str(), id_, data),
        ("missed", None, json!({"missed":4}))
    );
    assert_eq!(events.frame()["text"], "6");
    let gone = server.error("GET", &format!("/sessions/{id}/frames/1/dissection"), "");
    assert_eq!(gone.1, "not_found");

    // Full while it runs; an ended session makes room by itself.
    let profile =
        json!({"transport":"udp","bind":"127.0.0.1:0","target":"127.0.0.1:9"}).to_string();
    let (status, code, error) = server.error("POST", "/sessions", &profile);
    assert_eq!((status, code.as_str()), (409, "session_limit"));
    assert_eq!(error["retryable"], true);
    server.call("DELETE", &format!("/sessions/{id}?keep_log=true"), "");
    assert_eq!(server.call("POST", "/sessions", &profile).status, 201);
    assert_eq!(server.error("GET", &format!("/sessions/{id}"), "").0, 404);
}

#[test]
fn errors_name_the_code_and_the_field() {
    let server = Server::start();
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    let used = server.get(&format!("/sessions/{id}"))["local"]
        .as_str()
        .unwrap()
        .to_owned();
    let used = format!(r#"{{"transport":"udp","bind":"{used}","target":"127.0.0.1:9"}}"#);
    let refused = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let refused = format!(r#"{{"transport":"tcp","target":"{}"}}"#, refused.unwrap());
    let s = |rest: &str| format!("/sessions/{id}{rest}");
    let dds = r#"{"transport":"dds","xml":"../x.xml","participant":"","writer":"","reader":""}"#;
    let too_many = "x".repeat(4 << 20 | 1);
    for (method, path, body, status, code, field) in [
        (
            "POST",
            "/sessions".to_owned(),
            "{",
            400,
            "invalid_json",
            None,
        ),
        (
            "POST",
            "/sessions".into(),
            "{}",
            400,
            "invalid_profile",
            Some("transport"),
        ),
        (
            "POST",
            "/sessions".into(),
            r#"{"transport":"ipx"}"#,
            400,
            "invalid_profile",
            Some("transport"),
        ),
        (
            "POST",
            "/sessions".into(),
            r#"{"transport":"tcp"}"#,
            400,
            "invalid_profile",
            Some("target"),
        ),
        (
            "POST",
            "/sessions".into(),
            r#"{"transport":"tcp","target":"x"}"#,
            400,
            "invalid_profile",
            Some("target"),
        ),
        (
            "POST",
            "/sessions".into(),
            dds,
            400,
            "invalid_file_name",
            Some("xml"),
        ),
        (
            "POST",
            "/sessions".into(),
            &used,
            409,
            "address_in_use",
            Some("bind"),
        ),
        (
            "POST",
            "/sessions".into(),
            &refused,
            502,
            "connect_failed",
            None,
        ),
        ("GET", "/sessions/none".into(), "", 404, "not_found", None),
        (
            "DELETE",
            "/sessions/none".into(),
            "",
            404,
            "not_found",
            None,
        ),
        ("POST", s("/send"), "{}", 422, "rejected", None),
        (
            "POST",
            s("/send"),
            r#"{"text":1}"#,
            400,
            "invalid_json",
            Some("text"),
        ),
        (
            "GET",
            s("/frames?limit=x"),
            "",
            400,
            "invalid_query",
            Some("limit"),
        ),
        (
            "GET",
            s("/frames?filter=ip.addr%20%3D"),
            "",
            400,
            "invalid_filter",
            Some("filter"),
        ),
        (
            "GET",
            s("/events?filter=tcp%20%26"),
            "",
            400,
            "invalid_filter",
            Some("filter"),
        ),
        (
            "GET",
            "/filters/check?filter=(tcp".into(),
            "",
            400,
            "invalid_filter",
            Some("filter"),
        ),
        (
            "GET",
            "/filters/check".into(),
            "",
            400,
            "invalid_query",
            Some("filter"),
        ),
        (
            "GET",
            s("/frames/x/dissection"),
            "",
            400,
            "invalid_path",
            None,
        ),
        (
            "GET",
            s("/frames/99/dissection"),
            "",
            404,
            "not_found",
            None,
        ),
        (
            "GET",
            s("/export?format=xls"),
            "",
            400,
            "invalid_query",
            Some("format"),
        ),
        (
            "GET",
            s("/export"),
            "",
            400,
            "invalid_query",
            Some("format"),
        ),
        ("POST", s("/record/stop"), "", 409, "not_recording", None),
        (
            "POST",
            s("/scenarios/run"),
            r#"{"steps":[]}"#,
            400,
            "invalid_scenario",
            Some("steps"),
        ),
        (
            "POST",
            s("/scenarios/run"),
            "{}",
            400,
            "invalid_scenario",
            Some("steps"),
        ),
        (
            "POST",
            s("/scenarios/run"),
            r#"{"scenario":"none"}"#,
            404,
            "not_found",
            None,
        ),
        (
            "POST",
            s("/scenarios/run"),
            r#"{"steps":[{"kind":"jump"}]}"#,
            400,
            "invalid_json",
            Some("steps[0].kind"),
        ),
        ("GET", "/runs/none".into(), "", 404, "not_found", None),
        (
            "POST",
            "/packets/build".into(),
            r#"{"blocks":[{"kind":"str","val":""},{"kind":"hex","val":"f"}]}"#,
            400,
            "invalid_block",
            Some("blocks[1]"),
        ),
        (
            "POST",
            "/packets/build".into(),
            r#"{"hex":"f"}"#,
            400,
            "invalid_payload",
            Some("hex"),
        ),
        (
            "POST",
            "/packets/build".into(),
            r#"{"json":"{"}"#,
            400,
            "invalid_payload",
            Some("json"),
        ),
        (
            "POST",
            "/packets/checksum".into(),
            r#"{"hex":"ff","algorithm":"md5"}"#,
            400,
            "invalid_json",
            Some("algorithm"),
        ),
        (
            "GET",
            "/dds/schema?file=../x.xml".into(),
            "",
            400,
            "invalid_file_name",
            Some("file"),
        ),
        (
            "GET",
            "/dds/schema?file=none.xml".into(),
            "",
            404,
            "not_found",
            Some("file"),
        ),
        (
            "POST",
            "/dds/schema".into(),
            "<dds>",
            400,
            "invalid_xml",
            None,
        ),
        (
            "POST",
            "/scenarios".into(),
            r#"{"name":"","steps":[]}"#,
            400,
            "invalid_scenario",
            Some("name"),
        ),
        (
            "POST",
            "/scenarios".into(),
            r#"{"name":"x"}"#,
            400,
            "invalid_json",
            Some("steps"),
        ),
        ("GET", "/scenarios/none".into(), "", 404, "not_found", None),
        (
            "DELETE",
            "/scenarios/none".into(),
            "",
            404,
            "not_found",
            None,
        ),
        ("GET", "/nothing".into(), "", 404, "not_found", None),
        (
            "PUT",
            "/sessions".into(),
            "",
            405,
            "method_not_allowed",
            None,
        ),
        (
            "POST",
            "/packets/build".into(),
            &too_many,
            413,
            "payload_too_large",
            None,
        ),
    ] {
        let (got, got_code, error) = server.error(method, &path, body);
        assert_eq!(
            (got, got_code.as_str()),
            (status, code),
            "{method} {path}: {error}"
        );
        assert_eq!(error["field"].as_str(), field, "{method} {path}: {error}");
    }
    let (_, _, error) = server.error("GET", "/filters/check?filter=ip.addr%20%3D", "");
    assert_eq!(error["details"], json!({"position":8,"length":1}));
    assert_eq!(
        server.call("GET", "/filters/check?filter=tcp", "").status,
        204
    );

    // The same request is only in flight once.
    server.post(&s("/record/start"), json!({}));
    let again = server.error("POST", &s("/record/start"), "");
    assert_eq!((again.0, again.1.as_str()), (409, "already_recording"));
}

#[test]
fn only_local_pages_and_token_holders_get_in() {
    let server = Server::start();
    let host = format!("Host: {}\r\n", server.address);
    let port = server.address.port();
    let status = |path: &str, headers: &str| {
        let reply = server.with_headers("GET", path, headers, "");
        (reply.status, reply)
    };
    let api = "/api/v1/sessions";
    assert_eq!(status(api, &host).0, 401);
    assert_eq!(
        status(api, &format!("{host}Authorization: Bearer no\r\n")).0,
        401
    );
    assert_eq!(status(api, &server.headers()).0, 200);
    let localhost = format!("Host: localhost:{port}\r\nAuthorization: Bearer {TOKEN}\r\n");
    assert_eq!(status(api, &localhost).0, 200);
    // The page of this server, without a token
    assert_eq!(
        status(api, &format!("{host}Origin: http://{}\r\n", server.address)).0,
        200
    );
    assert_eq!(
        status(api, &format!("{host}Sec-Fetch-Site: same-origin\r\n")).0,
        200
    );
    // Other pages, even when they know the token
    for page in [
        "Origin: https://evil.example\r\n",
        "Sec-Fetch-Site: cross-site\r\n",
    ] {
        let (code, reply) = status(api, &format!("{}{page}", server.headers()));
        assert_eq!(
            (code, &reply.json()["code"]),
            (403, &json!("forbidden_origin"))
        );
    }
    // DNS rebinding, for the API and the page
    for path in [api, "/", "/session.js"] {
        for host in ["evil.example".to_owned(), format!("evil.example:{port}")] {
            let headers = format!("Host: {host}\r\nAuthorization: Bearer {TOKEN}\r\n");
            assert_eq!(status(path, &headers).0, 403, "{path} {host}");
        }
    }
    let (code, page) = status("/", &host);
    assert_eq!(code, 200);
    assert!(page.head.contains("content-security-policy"));
    for part in ["HORAI", "/favicon.svg", "scenario-pane"] {
        assert!(page.body.contains(part));
    }
    // The interfaces the API replaced
    for old in ["/session", "/api/interfaces", "/api/dds-xml?file=a.xml"] {
        assert_eq!(status(old, &server.headers()).0, 404, "{old}");
    }
}

#[test]
fn scenarios_are_stored_for_everyone_and_runs_can_be_controlled() {
    let dir = std::env::temp_dir().join(format!("horai-api-{}", std::process::id()));
    let path: PathBuf = dir.join("scenarios.json");
    let server = serve(Api::new(Some(path.clone())));
    let saved = json!({"name":"느린/점검","steps":[{"kind":"delay","ms":60000}]});
    let body = saved.to_string();
    assert_eq!(server.call("POST", "/scenarios", &body).status, 201);
    assert_eq!(server.call("POST", "/scenarios", &body).status, 200);

    let other = serve(Api::new(Some(path)));
    let name = "/scenarios/%EB%8A%90%EB%A6%B0%2F%EC%A0%90%EA%B2%80";
    assert_eq!(other.get(name), saved);
    assert_eq!(
        other.get("/scenarios")["scenarios"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let id = other.udp_session(silent().local_addr().unwrap());
    let run = other.post(
        &format!("/sessions/{id}/scenarios/run"),
        json!({"scenario":"느린/점검"}),
    );
    let run = format!("/runs/{}", run["run_id"].as_str().unwrap());
    let act = |action: &str| other.post(&format!("{run}/{action}"), json!({}));
    assert_eq!(act("pause")["status"], "paused");
    assert_eq!(act("resume")["status"], "running");
    act("stop");
    let report = other.get(&format!("{run}?wait_ms=5000"));
    assert_eq!(report["status"], "stopped");
    assert_eq!(report["steps"][0]["status"], "skipped");
    assert_eq!(other.error("POST", &format!("{run}/jump"), "").0, 404);
    // Its report outlives the session.
    other.call("DELETE", &format!("/sessions/{id}"), "");
    assert_eq!(other.get(&run)["status"], "stopped");

    assert_eq!(server.call("DELETE", name, "").status, 204);
    assert_eq!(other.error("GET", name, "").0, 404);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_tcp_server_session_and_a_multicast_session() {
    let server = Server::start();
    let info = server.post(
        "/sessions",
        json!({"transport":"tcp","role":"server","bind":"127.0.0.1:0"}),
    );
    assert_eq!(info["profile"]["role"], "server");
    let id = info["id"].as_str().unwrap();
    let mut events = server.events(&format!("/sessions/{id}/events"), None);
    for _ in 0..2 {
        let client = TcpStream::connect(info["local"].as_str().unwrap()).unwrap();
        (&client).write_all(b"hi\n").unwrap();
        let name = client.local_addr().unwrap().to_string();
        loop {
            let (kind, _, data) = events.next().unwrap();
            if kind == "frame" {
                assert_eq!((&data["text"], &data["peer"]), (&json!("hi"), &json!(name)));
                break;
            }
        }
        let peers = &server.get(&format!("/sessions/{id}"))["peers"];
        assert_eq!(*peers, json!([name]));
        drop(client);
        loop {
            let (kind, _, data) = events.next().unwrap();
            if kind == "status" && data["status"]["state"] == "disconnected" {
                break;
            }
        }
    }
    assert_eq!(server.get("/status")["active_sessions"], 1);

    let info = server.post(
        "/sessions",
        json!({"transport":"udp","bind":"0.0.0.0:0","target":"127.0.0.1:9","multicast":["239.255.12.34"]}),
    );
    assert_eq!(info["profile"]["multicast"], json!(["239.255.12.34"]));
    for (body, field) in [
        (json!({"transport":"tcp","role":"server"}), "bind"),
        (json!({"transport":"tcp","role":"x"}), "role"),
        (
            json!({"transport":"udp","bind":"0.0.0.0:0","target":"127.0.0.1:9","multicast":["x"]}),
            "multicast",
        ),
        (
            json!({"transport":"udp","bind":"0.0.0.0:0","target":"127.0.0.1:9","multicast":["1.2.3.4"]}),
            "multicast",
        ),
        (
            json!({"transport":"dds","participant":"P","writer":"W","reader":"R"}),
            "xml",
        ),
    ] {
        let (status, code, error) = server.error("POST", "/sessions", &body.to_string());
        assert_eq!((status, code.as_str()), (400, "invalid_profile"), "{error}");
        assert_eq!(error["field"], field, "{error}");
    }
}

#[test]
fn dds_with_the_xml_in_the_request_and_another_qos() {
    let xml = r#"<dds><types><struct name="Ping"><member name="n" type="int32"/></struct></types>
        <qos_library name="Q"><qos_profile name="Safe"><datawriter_qos><reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability></datawriter_qos></qos_profile></qos_library>
        <domain_library name="D"><domain name="D" domain_id="93"><register_type name="Ping" type_ref="Ping"/><topic name="Ping" register_type_ref="Ping"/></domain></domain_library>
        <domain_participant_library name="L"><domain_participant name="A" domain_ref="D::D">
        <publisher name="P"><data_writer name="W" topic_ref="Ping"/></publisher>
        <subscriber name="S"><data_reader name="R" topic_ref="Ping"/></subscriber>
        </domain_participant></domain_participant_library></dds>"#;
    let server = Server::start();
    let mut profile = json!({"transport":"dds","xml_content":xml,"participant":"L::A",
        "writer":"P::W","reader":"","qos":"Q::Safe"});
    let info = server.post("/sessions", profile.clone());
    assert_eq!(info["profile"]["qos"], "Q::Safe");
    assert!(info["profile"].get("xml_content").is_none());
    let id = info["id"].as_str().unwrap();
    server.post(&format!("/sessions/{id}/send"), json!({"json":{"n":5}}));
    let mut reading = profile.clone();
    reading["writer"] = "".into();
    reading["reader"] = "S::R".into();
    server.post("/sessions", reading);

    profile["qos"] = "Q::Nope".into();
    let (status, code, error) = server.error("POST", "/sessions", &profile.to_string());
    assert_eq!((status, code.as_str()), (400, "invalid_config"));
    assert!(error["message"].as_str().unwrap().contains("Q::Safe"));
}

#[test]
fn status_run_history_and_continued_recordings() {
    let server = Server::start();
    let status = server.get("/status");
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(status["active_sessions"], 0);
    assert!(["rtps", "connext"].contains(&status["dds_backend"].as_str().unwrap()));
    let capabilities = status["capabilities"].as_array().unwrap();
    assert!(capabilities.contains(&json!("tcp.server")));

    let (a, b) = (
        server.udp_session(udp_echo()),
        server.udp_session(udp_echo()),
    );
    let run = |id: &str, pattern: &str| {
        let steps = json!([{"kind":"send","payload":"x"},
            {"kind":"expect","pattern":pattern,"timeout":200}]);
        let run = server.post(
            &format!("/sessions/{id}/scenarios/run"),
            json!({"name":pattern,"steps":steps}),
        );
        let run = run["run_id"].as_str().unwrap().to_owned();
        server.get(&format!("/runs/{run}?wait_ms=5000"));
        run
    };
    assert_eq!(server.get("/runs"), json!({"runs":[]}));
    let (good, bad) = (run(&a, "x"), run(&b, "nope"));
    let runs = server.get("/runs");
    assert_eq!(runs["runs"][0]["run_id"], json!(bad));
    assert_eq!(runs["runs"][0]["error"], "timed out");
    assert_eq!(runs["runs"][1]["run_id"], json!(good));
    assert_eq!(runs["runs"][1]["status"], "passed");
    assert_eq!(runs["runs"][1]["steps"], 2);
    let runs = server.get(&format!("/runs?session={a}"));
    assert_eq!(runs["runs"].as_array().unwrap().len(), 1);

    let record = |action: &str| {
        let recording = server.post(&format!("/sessions/{a}/record/{action}"), json!({}));
        let steps = recording["steps"].as_array().unwrap().iter();
        let sent = steps.filter(|step| step["kind"] == "send");
        sent.map(|step| step["payload"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let send = |text: &str| server.post(&format!("/sessions/{a}/send"), json!({"text":text}));
    assert!(record("start?mode=append").is_empty());
    send("1");
    assert_eq!(record("stop"), ["1"]);
    send("not recorded");
    assert_eq!(record("start?mode=append"), ["1"]);
    send("2");
    assert_eq!(record("stop"), ["1", "2"]);
    assert!(record("start").is_empty());
    send("3");
    assert_eq!(record("stop"), ["3"]);
    let path = format!("/sessions/{a}/record/start?mode=x");
    assert_eq!(server.error("POST", &path, "").0, 400);
}

/// Clients may send the headers and the body separately. An answer that overtakes the body must
/// not cost the connection: closing it with unread data resets it, and the answer is lost.
#[test]
fn a_late_body_that_no_handler_reads_does_not_break_the_connection() {
    let server = Server::start();
    let peer = silent();
    let id = server.udp_session(peer.local_addr().unwrap());
    let auth = server.headers();
    let anonymous = format!("Host: {}\r\n", server.address);
    let record = format!("/api/v1/sessions/{id}/record");

    for (path, headers, status) in [
        (format!("{record}/start"), &auth, 200),
        (format!("{record}/stop"), &auth, 200),
        ("/api/v1/runs/none/stop".into(), &auth, 404),
        ("/api/v1/sessions".into(), &anonymous, 401),
    ] {
        let mut stream = TcpStream::connect(server.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut answer = || {
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).map_err(|e| e.to_string())?;
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head += &line;
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).map_err(|e| e.to_string())?;
            let status = head.split(' ').nth(1).ok_or("the connection was closed")?;
            Ok::<u16, String>(status.parse().unwrap())
        };

        let head = format!("POST {path} HTTP/1.1\r\n{headers}Content-Length: 2\r\n\r\n");
        stream.write_all(head.as_bytes()).unwrap();
        // Long enough for a server that does not wait for the body to answer.
        thread::sleep(Duration::from_millis(200));
        let _ = stream.write_all(b"{}");
        assert_eq!(answer(), Ok(status), "{path}");

        let next = format!("GET /api/v1/status HTTP/1.1\r\n{auth}\r\n");
        let _ = stream.write_all(next.as_bytes());
        assert_eq!(answer(), Ok(200), "the request after {path}");
    }
}
