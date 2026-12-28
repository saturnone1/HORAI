use sf_app::{
    manager::{
        ManagerConfig, Record, RecordBody, SendError, SendRequest, SessionHandle, SessionManager,
        SessionState,
    },
    Profile, TcpRole,
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::Arc,
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(5);

fn peer() -> UdpSocket {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(WAIT)).unwrap();
    peer
}

fn udp(peer: &UdpSocket) -> Profile {
    Profile::Udp {
        bind: "127.0.0.1:0".into(),
        target: peer.local_addr().unwrap().to_string(),
        multicast: vec![],
        interface: None,
        broadcast: false,
    }
}

fn send(session: &SessionHandle, text: &str) -> u64 {
    let ticket = session.try_submit(SendRequest::text(text)).unwrap();
    ticket.blocking_wait().unwrap().seq
}

/// Waits until the log reaches `seq` and returns all of it.
fn log_until(session: &SessionHandle, seq: u64) -> Vec<Arc<Record>> {
    assert!(session.wait(seq - 1, 1, WAIT).last_seq >= seq, "no record");
    session.read(0, usize::MAX).records
}

fn seqs(records: &[Arc<Record>]) -> Vec<u64> {
    records.iter().map(|r| r.seq).collect()
}

#[test]
fn sessions_are_independent_and_release_their_port_on_close() {
    let manager = SessionManager::default();
    let peer = peer();
    let a = manager.open(udp(&peer)).unwrap();
    let b = manager.open(udp(&peer)).unwrap();
    assert_ne!(a.id(), b.id());
    assert_eq!(manager.list().len(), 2);
    assert!(manager.get("nope").is_none());
    assert!(manager.close("nope").unwrap().is_none());

    send(&a, "only a");
    let port = a.local_addr().unwrap();
    let info = manager.close(a.id().as_str()).unwrap().unwrap();
    assert_eq!((info.state, info.error), (SessionState::Closed, None));
    assert_eq!((info.stats.tx, info.stats.tx_bytes), (1, 6));
    UdpSocket::bind(port).expect("port released");
    assert_eq!(
        a.try_submit(SendRequest::text("late")).unwrap_err(),
        SendError::Closed
    );

    assert!(manager.get(a.id().as_str()).is_none());
    assert_eq!(manager.list()[0].id, *b.id());
    assert_eq!(b.info().stats.tx, 0);
    send(&b, "still works");
}

#[test]
fn log_orders_tx_and_rx_and_resumes_after_a_sequence() {
    let manager = SessionManager::default();
    let peer = peer();
    let session = manager.open(udp(&peer)).unwrap();
    assert_eq!(send(&session, "ping"), 1);
    peer.send_to(b"pong", session.local_addr().unwrap())
        .unwrap();
    log_until(&session, 2);
    assert_eq!(send(&session, "again"), 3);

    let records = session.read(0, usize::MAX).records;
    assert_eq!(seqs(&records), [1, 2, 3]);
    assert!(matches!(&records[0].body, RecordBody::Tx { data, .. } if data.bytes() == b"ping"));
    assert!(matches!(&records[1].body, RecordBody::Rx { data, .. } if data.bytes() == b"pong"));

    assert_eq!(seqs(&session.read(1, 1).records), [2]);
    assert_eq!(seqs(&session.read(2, 10).records), [3]);
    for beyond in [3, 1000, u64::MAX] {
        let page = session.read(beyond, 10);
        assert!(page.records.is_empty() && page.missed == 0 && page.last_seq == 3);
    }
    let stats = session.info().stats;
    assert_eq!((stats.tx, stats.rx, stats.rx_bytes), (2, 1, 4));
}

#[test]
fn log_is_bounded_by_count_and_bytes_and_reports_what_was_missed() {
    let peer = peer();
    let by_count = SessionManager::new(ManagerConfig {
        max_records: 3,
        ..ManagerConfig::default()
    });
    let session = by_count.open(udp(&peer)).unwrap();
    for n in 0..10 {
        send(&session, &n.to_string());
    }
    let page = session.read(2, 100);
    assert_eq!((seqs(&page.records), page.missed), (vec![8, 9, 10], 5));
    let info = session.info();
    assert_eq!((info.first_seq, info.last_seq, info.stats.tx), (8, 10, 10));

    let by_bytes = SessionManager::new(ManagerConfig {
        max_bytes: 5000,
        ..ManagerConfig::default()
    });
    let session = by_bytes.open(udp(&peer)).unwrap();
    for _ in 0..5 {
        send(&session, &"x".repeat(2000));
    }
    assert_eq!(seqs(&session.read(0, 100).records), [4, 5]);
    send(&session, &"x".repeat(9000));
    assert_eq!(seqs(&session.read(0, 100).records), [6]);
}

#[test]
fn outcomes_are_matched_by_request_id() {
    let manager = SessionManager::default();
    let peer = peer();
    let session = manager.open(udp(&peer)).unwrap();
    let submit = |request: SendRequest| session.try_submit(request).unwrap();
    let good = submit(SendRequest::text("a").with_id("good"));
    let bad = submit(SendRequest {
        hex: Some("zz".into()),
        ..SendRequest::default().with_id("bad")
    });
    let generated = submit(SendRequest::text("b"));

    let generated_id = generated.req_id().to_owned();
    let ack = generated.blocking_wait().unwrap();
    assert_eq!((ack.req_id, ack.seq, ack.count), (generated_id, 3, 2));
    let SendError::Rejected { seq: 2, reason } = bad.blocking_wait().unwrap_err() else {
        panic!("expected a rejection");
    };
    assert!(reason.contains("hex"), "{reason}");
    let ack = good.blocking_wait().unwrap();
    assert_eq!((ack.req_id.as_str(), ack.seq, ack.size), ("good", 1, 1));

    let records = session.read(0, 10).records;
    assert!(matches!(&records[0].body, RecordBody::Tx { req_id, .. } if req_id == "good"));
    assert!(matches!(&records[1].body, RecordBody::Rejected { req_id, .. } if req_id == "bad"));
    assert_eq!(session.info().stats.rejected, 1);
    // A finished id may be used again.
    submit(SendRequest::text("c").with_id("good"))
        .blocking_wait()
        .unwrap();
}

#[test]
fn a_session_that_ends_by_itself_stays_readable_until_closed() {
    let manager = SessionManager::default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let session = manager
        .open(Profile::Tcp {
            role: Default::default(),
            target: Some(listener.local_addr().unwrap().to_string()),
            framing: Default::default(),
            bind: None,
        })
        .unwrap();
    drop(listener.accept().unwrap());
    let records = log_until(&session, 2);
    assert!(matches!(&records[0].body, RecordBody::Status { .. }));
    assert!(matches!(
        &records[1].body,
        RecordBody::Closed { reason: Some(_) }
    ));
    let info = &manager.list()[0];
    assert_eq!(info.state, SessionState::Closed);
    assert!(info.error.is_some());
    assert!(manager.close(session.id().as_str()).unwrap().is_some());
    assert!(manager.list().is_empty());
}

#[test]
fn session_count_is_limited() {
    let manager = SessionManager::new(ManagerConfig {
        max_sessions: 1,
        ..ManagerConfig::default()
    });
    let peer = peer();
    let first = manager.open(udp(&peer)).unwrap();
    assert!(manager.open(udp(&peer)).is_err());
    manager.close(first.id().as_str()).unwrap();
    manager.open(udp(&peer)).unwrap();
}

#[tokio::test]
async fn subscribers_see_the_same_records_and_can_resume() {
    let manager = SessionManager::default();
    let peer = peer();
    let session = manager.open(udp(&peer)).unwrap();
    let follow = |after: u64| {
        let mut subscription = session.subscribe(after);
        tokio::spawn(async move {
            let mut seen = vec![];
            while let Some(page) = subscription.next().await {
                assert_eq!(page.missed, 0);
                seen.extend(page.records.iter().map(|r| r.seq));
            }
            seen
        })
    };
    let (ui, agent) = (follow(0), follow(0));
    // More than one page and more than the command queue holds.
    for n in 0..300 {
        session
            .submit(SendRequest::text(n.to_string()))
            .await
            .unwrap();
    }
    let last = session.submit(SendRequest::text("last")).await.unwrap();
    assert_eq!(last.wait().await.unwrap().seq, 301);
    let late = follow(299);
    let id = session.id().clone();
    tokio::task::spawn_blocking(move || manager.close(id.as_str()).unwrap())
        .await
        .unwrap();

    // 301 sends plus the closing record; every subscription ends by itself.
    let expected: Vec<u64> = (1..=302).collect();
    assert_eq!(ui.await.unwrap(), expected);
    assert_eq!(agent.await.unwrap(), expected);
    assert_eq!(late.await.unwrap(), [300, 301, 302]);
}

#[tokio::test]
async fn an_id_in_flight_cannot_be_reused() {
    let manager = SessionManager::default();
    let peer = peer();
    let session = manager.open(udp(&peer)).unwrap();
    // The worker handles commands in order, so "x" stays queued behind this backlog only
    // sometimes; retry until the overlap is observed.
    for _ in 0..200 {
        let first = session
            .submit(SendRequest::text("1").with_id("x"))
            .await
            .unwrap();
        let second = session.submit(SendRequest::text("2").with_id("x")).await;
        first.wait().await.unwrap();
        match second {
            Err(error) => {
                assert_eq!(error, SendError::DuplicateRequest("x".into()));
                return;
            }
            Ok(ticket) => drop(ticket.wait().await),
        }
    }
    panic!("overlap never observed");
}

#[test]
fn a_tcp_server_talks_to_all_or_one_of_its_clients_and_outlives_them() {
    let manager = SessionManager::default();
    let session = manager
        .open(Profile::Tcp {
            role: TcpRole::Server,
            target: None,
            framing: Default::default(),
            bind: Some("127.0.0.1:0".into()),
        })
        .unwrap();
    let refused = session.try_submit(SendRequest::text("nobody")).unwrap();
    assert!(refused.blocking_wait().is_err());

    let connect = || {
        let client = TcpStream::connect(session.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        client
    };
    let (a, b) = (connect(), connect());
    log_until(&session, 3);
    let name = |client: &TcpStream| client.local_addr().unwrap().to_string();
    let mut peers = vec![name(&a), name(&b)];
    peers.sort();
    let mut known = session.info().peers;
    known.sort();
    assert_eq!(known, peers);

    let line = |client: &TcpStream| {
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).unwrap();
        line
    };
    let seq = send(&session, "all");
    assert_eq!((line(&a), line(&b)), ("all\n".into(), "all\n".into()));
    let frame = session.frame(seq).unwrap();
    assert_eq!((frame.peer.as_str(), frame.dst), ("*", None));
    let mut only_b = SendRequest::text("b");
    only_b.to = Some(name(&b));
    let ticket = session.try_submit(only_b).unwrap();
    ticket.blocking_wait().unwrap();
    assert_eq!(line(&b), "b\n");

    let seq = session.info().last_seq;
    drop(a);
    log_until(&session, seq + 1);
    assert_eq!(session.info().peers, [name(&b)]);
    (&b).write_all(b"still here\n").unwrap();
    let records = log_until(&session, seq + 2);
    let RecordBody::Rx { source, data, .. } = &records.last().unwrap().body else {
        panic!("no message");
    };
    assert_eq!((source, &*data.text()), (&name(&b), "still here"));

    let port = session.local_addr().unwrap();
    manager.close(session.id().as_str()).unwrap();
    assert!(session.info().peers.is_empty());
    TcpListener::bind(port).expect("port released");
}

#[test]
fn profiles_say_which_setting_does_not_fit() {
    let field = |json: serde_json::Value| {
        let profile: Profile = serde_json::from_value(json).unwrap();
        let error = profile.check().unwrap_err();
        assert!(profile.open().is_err());
        error.field
    };
    let local = "127.0.0.1:0";
    let tcp = |rest: serde_json::Value| {
        let mut json = serde_json::json!({"transport":"tcp"});
        json.as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        json
    };
    assert_eq!(field(tcp(serde_json::json!({}))), "target");
    assert_eq!(field(tcp(serde_json::json!({"role":"server"}))), "bind");
    let both = serde_json::json!({"role":"server","bind":local,"target":local});
    assert_eq!(field(tcp(both)), "target");
    let udp = |bind: &str, group: &str| serde_json::json!({"transport":"udp","bind":bind,"target":local,"multicast":[group]});
    assert_eq!(field(udp(local, "10.0.0.1")), "multicast");
    assert_eq!(field(udp("[::1]:0", "239.1.2.3")), "bind");
    let dds = serde_json::json!({"transport":"dds","participant":"","writer":"","reader":""});
    assert_eq!(field(dds), "xml");
}

#[test]
fn a_command_reaches_an_idle_session_at_once() {
    let manager = SessionManager::default();
    let peer = peer();
    let session = manager.open(udp(&peer)).unwrap();
    // Let the worker settle into its wait.
    std::thread::sleep(Duration::from_millis(100));
    let mut times = Vec::new();
    for i in 0..20 {
        let start = std::time::Instant::now();
        send(&session, &format!("m{i}"));
        times.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(7));
    }
    times.sort();
    // The worker used to sleep out its 20 ms wait before it saw the command.
    assert!(
        times[times.len() / 2] < Duration::from_millis(8),
        "median acknowledgement took {:?}",
        times[times.len() / 2]
    );
}
