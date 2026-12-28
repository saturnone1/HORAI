use sf_app::{
    manager::{ManagerConfig, SendRequest, SessionHandle, SessionManager},
    packet::Checksum,
    scenario::{MatchMode, Recorder, RunStatus, Scenario, ScenarioRun, SendMode, Step, StepStatus},
    Profile,
};
use std::{
    net::UdpSocket,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use StepStatus::{Failed, Passed, Skipped};

const WAIT: Duration = Duration::from_secs(20);

fn open(manager: &SessionManager, peer: &UdpSocket) -> SessionHandle {
    manager
        .open(Profile::Udp {
            bind: "127.0.0.1:0".into(),
            target: peer.local_addr().unwrap().to_string(),
            multicast: vec![],
            interface: None,
            broadcast: false,
        })
        .unwrap()
}

/// A peer that returns every datagram and reports what it received.
fn echo() -> (UdpSocket, Receiver<Vec<u8>>) {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let socket = peer.try_clone().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = [0; 2048];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let _ = socket.send_to(&buf[..n], from);
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    (peer, rx)
}

fn silent() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").unwrap()
}

fn start(session: &SessionHandle, steps: &str) -> ScenarioRun {
    let scenario = Scenario {
        name: "test".into(),
        proto: None,
        steps: serde_json::from_str(steps).unwrap(),
    };
    ScenarioRun::start(session.clone(), scenario).unwrap()
}

fn statuses(run: &ScenarioRun) -> Vec<StepStatus> {
    let report = run.wait(WAIT);
    assert!(report.finished(), "{report:?}");
    report.steps.iter().map(|s| s.status).collect()
}

fn send(session: &SessionHandle, text: &str) {
    let ticket = session.try_submit(SendRequest::text(text)).unwrap();
    ticket.blocking_wait().unwrap();
}

#[test]
fn the_default_ui_scenario_runs_unchanged() {
    let (peer, received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let scenario: Scenario = serde_json::from_str(
        r#"{"name":"루프백 기본 검증","steps":[
            {"kind":"send","mode":"text","payload":"PING_01","to":""},
            {"kind":"expect","match":"text","pattern":"ping_01","timeout":1500},
            {"kind":"delay","ms":50},
            {"kind":"send","mode":"json","payload":"{ \"id\": 7, \"a b\":\"x \\\" y\" }","to":""},
            {"kind":"expect","match":"text","pattern":"\"id\":7","timeout":1500}
        ]}"#,
    )
    .unwrap();
    let run = ScenarioRun::start(session, scenario).unwrap();
    assert_eq!(statuses(&run), [Passed; 5]);
    let report = run.report();
    assert_eq!((report.status, report.passed), (RunStatus::Passed, 5));
    let seqs: Vec<_> = report.steps.iter().map(|s| s.matched_seq).collect();
    assert_eq!(seqs, [Some(1), Some(2), None, Some(3), Some(4)]);
    assert!(report.steps[2].elapsed_ms >= 50);
    assert_eq!(received.recv().unwrap(), b"PING_01");
    // Whitespace goes, key order and strings stay.
    assert_eq!(received.recv().unwrap(), br#"{"id":7,"a b":"x \" y"}"#);
    let json = serde_json::to_value(report).unwrap();
    assert_eq!(json["status"], "passed");
    assert_eq!(json["steps"][0]["matched_seq"], 1);
}

/// D3: a refused command must not pass.
#[test]
fn send_fails_when_the_session_refuses_it() {
    let manager = SessionManager::default();
    let session = open(&manager, &silent());
    for (step, reason) in [
        (r#"{"kind":"send","payload":"x","to":"bad"}"#, "bad"),
        (r#"{"kind":"send","mode":"hex","payload":"zz"}"#, "hex"),
        (r#"{"kind":"send","mode":"json","payload":"{"}"#, "JSON"),
    ] {
        let run = start(&session, &format!(r#"[{step},{{"kind":"delay","ms":1}}]"#));
        assert_eq!(statuses(&run), [Failed, Skipped], "{step}");
        let report = run.report();
        assert_eq!(report.status, RunStatus::Failed);
        let error = report.steps[0].error.as_deref().unwrap();
        assert!(error.contains(reason), "{error}");
        assert_eq!(report.steps[0].matched_seq, None);
    }
    manager.close(session.id().as_str()).unwrap();
    let run = start(&session, r#"[{"kind":"send","payload":"x"}]"#);
    assert_eq!(statuses(&run), [Failed]);
}

/// D4: a checksum is attached because the step says so, and exactly once through a recording.
#[test]
fn checksums_belong_to_the_step_and_survive_recording_once() {
    let (peer, received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let recorder = Recorder::start(session.clone());
    let run = start(
        &session,
        r#"[{"kind":"send","mode":"hex","payload":"ff 02","checksum":"crc16m"},
            {"kind":"expect","match":"hex","pattern":"ff02","timeout":2000},
            {"kind":"send","mode":"hex","payload":"ff 02"},
            {"kind":"expect","match":"hex","pattern":"ff 02","timeout":2000}]"#,
    );
    assert_eq!(statuses(&run), [Passed; 4]);
    let mut with_checksum = vec![0xff, 0x02];
    with_checksum.extend(Checksum::Crc16m.compute(&[0xff, 0x02]));
    let sent = [with_checksum, vec![0xff, 0x02]];
    assert_eq!([received.recv().unwrap(), received.recv().unwrap()], sent);

    let steps = recorder.recording().steps;
    assert!(matches!(
        &steps[0],
        Step::Send {
            mode: SendMode::Hex,
            checksum: None,
            ..
        }
    ));
    let replay = Scenario {
        name: "replay".into(),
        proto: None,
        steps,
    };
    let replay: Scenario = serde_json::from_str(&serde_json::to_string(&replay).unwrap()).unwrap();
    let run = ScenarioRun::start(session, replay).unwrap();
    assert_eq!(statuses(&run), [Passed; 4]);
    assert_eq!([received.recv().unwrap(), received.recv().unwrap()], sent);
}

/// D5: an answer that arrives while a delay runs still counts.
#[test]
fn expect_finds_an_answer_that_came_during_a_delay() {
    let (peer, _received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"EARLY"},{"kind":"delay","ms":300},
            {"kind":"expect","pattern":"EARLY","timeout":100}]"#,
    );
    assert_eq!(statuses(&run), [Passed; 3]);
    let report = run.report();
    assert_eq!(report.steps[2].matched_seq, Some(2));
    assert!(report.steps[2].elapsed_ms < 100);
}

#[test]
fn expect_ignores_what_came_before_the_send_and_consumes_matches() {
    let peer = silent();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let to = session.local_addr().unwrap();
    peer.send_to(b"READY", to).unwrap();
    assert_eq!(session.wait(0, 1, WAIT).last_seq, 1);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"go"},{"kind":"expect","pattern":"READY","timeout":150}]"#,
    );
    assert_eq!(statuses(&run), [Passed, Failed]);
    let error = run.report().steps[1].error.clone().unwrap();
    assert_eq!(error, "timed out");

    // Answers to several sends are matched in order, each once.
    let (peer, _received) = echo();
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"A1"},{"kind":"send","payload":"A2"},
            {"kind":"delay","ms":100},
            {"kind":"expect","pattern":"A","timeout":500},
            {"kind":"expect","pattern":"A","timeout":500},
            {"kind":"expect","pattern":"A","timeout":100}]"#,
    );
    assert_eq!(
        statuses(&run),
        [Passed, Passed, Passed, Passed, Passed, Failed]
    );
    let report = run.report();
    let (first, second) = (report.steps[3].matched_seq, report.steps[4].matched_seq);
    assert!(first.is_some() && first < second, "{first:?} {second:?}");
}

#[test]
fn expect_times_out_under_a_stream_of_other_messages() {
    let peer = silent();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let to = session.local_addr().unwrap();
    let run = start(
        &session,
        r#"[{"kind":"expect","pattern":"never","timeout":300}]"#,
    );
    let started = Instant::now();
    while !run.report().finished() && started.elapsed() < WAIT {
        peer.send_to(b"noise", to).unwrap();
        thread::sleep(Duration::from_micros(200));
    }
    assert_eq!(statuses(&run), [Failed]);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn expect_says_when_the_log_was_too_short() {
    let peer = silent();
    let manager = SessionManager::new(ManagerConfig {
        max_records: 2,
        ..ManagerConfig::default()
    });
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"go"},{"kind":"delay","ms":300},
            {"kind":"expect","pattern":"m0","timeout":50}]"#,
    );
    session.wait(0, 1, WAIT);
    for n in 0..5 {
        let message = format!("m{n}");
        peer.send_to(message.as_bytes(), session.local_addr().unwrap())
            .unwrap();
    }
    assert_eq!(statuses(&run), [Passed, Passed, Failed]);
    let error = run.report().steps[2].error.clone().unwrap();
    assert!(error.contains("no longer available"), "{error}");
}

#[test]
fn loops_repeat_everything_above_them() {
    let (peer, received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"L"},{"kind":"expect","pattern":"L"},
            {"kind":"loop","count":3},{"kind":"send","payload":"end"},{"kind":"loop","count":0}]"#,
    );
    assert_eq!(statuses(&run), [Passed; 5]);
    let runs: Vec<_> = run.report().steps.iter().map(|s| s.runs).collect();
    assert_eq!(runs, [3, 3, 3, 1, 1]);
    let sent: Vec<_> = (0..4).map(|_| received.recv().unwrap()).collect();
    assert_eq!(sent, [&b"L"[..], b"L", b"L", b"end"]);
}

#[test]
fn runs_can_be_paused_stopped_and_end_with_the_session() {
    let manager = SessionManager::default();
    let session = open(&manager, &silent());
    let run = start(
        &session,
        r#"[{"kind":"delay","ms":200},{"kind":"send","payload":"x"}]"#,
    );
    run.pause();
    let report = run.wait(Duration::from_millis(500));
    assert_eq!(report.status, RunStatus::Paused);
    assert_eq!(session.info().stats.tx, 0);
    run.resume();
    assert_eq!(statuses(&run), [Passed, Passed]);

    for step in [
        r#"{"kind":"delay","ms":60000}"#,
        r#"{"kind":"expect","pattern":"x","timeout":60000}"#,
    ] {
        let run = start(&session, &format!("[{step}]"));
        thread::sleep(Duration::from_millis(50));
        let asked = Instant::now();
        run.stop();
        assert_eq!(statuses(&run), [Skipped]);
        assert_eq!(run.report().status, RunStatus::Stopped);
        assert!(asked.elapsed() < Duration::from_secs(1));
    }

    let waiting = start(
        &session,
        r#"[{"kind":"expect","pattern":"x","timeout":60000}]"#,
    );
    let sleeping = start(&session, r#"[{"kind":"delay","ms":60000}]"#);
    manager.close(session.id().as_str()).unwrap();
    for run in [waiting, sleeping] {
        assert_eq!(statuses(&run), [Failed]);
        let error = run.report().steps[0].error.clone().unwrap();
        assert!(error.contains("closed"), "{error}");
    }
}

#[test]
fn expectation_preserves_remaining_time_across_pause() {
    let manager = SessionManager::default();
    let session = open(&manager, &silent());
    let run = start(
        &session,
        r#"[{"kind":"expect","pattern":"x","timeout":400}]"#,
    );
    thread::sleep(Duration::from_millis(100));
    run.pause();
    assert_eq!(
        run.wait(Duration::from_millis(500)).status,
        RunStatus::Paused
    );
    run.resume();
    assert_eq!(
        run.wait(Duration::from_millis(100)).status,
        RunStatus::Running
    );
    assert_eq!(statuses(&run), [Failed]);
    assert_eq!(run.report().steps[0].error.as_deref(), Some("timed out"));
}

#[test]
fn recording_keeps_printable_hex_and_default_udp_destination() {
    let manager = SessionManager::default();
    let peer = silent();
    let session = open(&manager, &peer);
    let recorder = Recorder::start(session.clone());
    session
        .try_submit(SendRequest {
            hex: Some("41 42".into()),
            ..Default::default()
        })
        .unwrap()
        .blocking_wait()
        .unwrap();
    let recording = recorder.recording();
    let [Step::Send {
        mode: SendMode::Hex,
        payload,
        to,
        ..
    }] = recording.steps.as_slice()
    else {
        panic!("{recording:?}");
    };
    assert_eq!(payload, "41 42");
    assert_eq!(*to, peer.local_addr().unwrap().to_string());
}

#[test]
fn recording_turns_live_traffic_into_steps() {
    let peer = silent();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    send(&session, "before");
    let recorder = Recorder::start(session.clone());
    assert!(recorder.recording().steps.is_empty());

    let to = session.local_addr().unwrap();
    let other = silent();
    let ticket = session.try_submit(SendRequest {
        to: Some(other.local_addr().unwrap().to_string()),
        ..SendRequest::text("질문")
    });
    ticket.unwrap().blocking_wait().unwrap();
    // Refused commands are not part of what happened on the wire.
    let refused = session.try_submit(SendRequest::default()).unwrap();
    refused.blocking_wait().unwrap_err();
    thread::sleep(Duration::from_millis(900));
    peer.send_to("답".repeat(100).as_bytes(), to).unwrap();
    session.wait(3, 1, WAIT);
    peer.send_to(b"\x02\xff", to).unwrap();
    session.wait(4, 1, WAIT);
    thread::sleep(Duration::from_millis(500));
    send(&session, "next");

    let recording = recorder.recording();
    assert_eq!(recording.missed, 0);
    let [Step::Send {
        mode: SendMode::Text,
        payload,
        to,
        ..
    }, Step::Expect {
        mode: MatchMode::Text,
        pattern,
        timeout,
        ..
    }, Step::Expect {
        mode: MatchMode::Hex,
        pattern: hex,
        timeout: 1500,
        ..
    }, Step::Delay { ms }, Step::Send { .. }] = &recording.steps[..]
    else {
        panic!("{recording:?}");
    };
    assert_eq!((payload.as_str(), hex.as_str()), ("질문", "02 ff"));
    assert_eq!(*to, other.local_addr().unwrap().to_string());
    assert_eq!(*pattern, "답".repeat(64));
    assert!(
        (1800..4000).contains(timeout),
        "slow answers get time: {timeout}"
    );
    assert!((500..2000).contains(ms), "{ms}");
}

/// A send repeats the same message at its own interval; a loop repeats only the steps it names.
#[test]
fn send_repeats_and_loop_covers_only_its_steps() {
    let (peer, received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"once"},
            {"kind":"expect","pattern":"once"},
            {"kind":"send","payload":"tick","repeat":3,"interval_ms":60},
            {"kind":"expect","pattern":"tick"},
            {"kind":"loop","count":3,"steps":1}]"#,
    );
    assert_eq!(statuses(&run), [Passed; 5]);
    let report = run.report();
    let runs: Vec<_> = report.steps.iter().map(|s| s.runs).collect();
    assert_eq!(runs, [1, 1, 1, 3, 3]);
    // "tick" went out 3 times, and the first send was not part of the loop.
    assert_eq!(received.recv().unwrap(), b"once");
    for _ in 0..3 {
        assert_eq!(received.recv().unwrap(), b"tick");
    }
    assert!(received.recv_timeout(Duration::from_millis(300)).is_err());
    assert!(report.steps[2].elapsed_ms >= 120);
}

/// An expect can be limited to the peer it comes from.
#[test]
fn expect_can_require_the_source() {
    let (peer, _received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let from = peer.local_addr().unwrap().to_string();
    let good = format!(
        r#"[{{"kind":"send","payload":"a"}},{{"kind":"expect","pattern":"a","from":"{from}"}}]"#
    );
    assert_eq!(statuses(&start(&session, &good)), [Passed; 2]);
    let bad = r#"[{"kind":"send","payload":"b"},
                  {"kind":"expect","pattern":"b","from":"10.9.9.9","timeout":300}]"#;
    assert_eq!(statuses(&start(&session, bad)), [Passed, Failed]);
}

/// A loop waits `interval_ms` between iterations (not after the final pass).
#[test]
fn loop_waits_interval_between_iterations() {
    let (peer, received) = echo();
    let manager = SessionManager::default();
    let session = open(&manager, &peer);
    let run = start(
        &session,
        r#"[{"kind":"send","payload":"beat"},
            {"kind":"expect","pattern":"beat","timeout":1500},
            {"kind":"loop","count":3,"steps":2,"interval_ms":80}]"#,
    );
    assert_eq!(statuses(&run), [Passed; 3]);
    let report = run.report();
    assert_eq!(report.steps[0].runs, 3);
    assert_eq!(report.steps[2].runs, 3);
    assert!(report.elapsed_ms >= 150, "elapsed {}", report.elapsed_ms);
    for _ in 0..3 {
        assert_eq!(received.recv().unwrap(), b"beat");
    }
}
