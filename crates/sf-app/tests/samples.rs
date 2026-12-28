//! The built-in samples: every one runs with nothing else around, and leaves nothing behind.

use sf_app::{
    manager::{Record, RecordBody, SendRequest, SessionHandle, SessionManager},
    samples::{RunningSample, Samples, SAMPLES},
    Profile,
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// DDS samples use fixed domain IDs (10, 20), so serialize DDS sample tests to avoid cross-talk.
static DDS_TEST_LOCK: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(20);

fn session(manager: &SessionManager, sample: &RunningSample, role: &str) -> SessionHandle {
    let entry = sample.sessions.iter().find(|s| s.role == role);
    let entry = entry.unwrap_or_else(|| panic!("no {role} in {sample:?}"));
    manager.get(&entry.session_id).unwrap()
}

/// The first `count` received messages.
fn received(session: &SessionHandle, count: usize) -> Vec<Arc<Record>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let mut records = session.read(0, usize::MAX).records;
        records.retain(|r| matches!(r.body, RecordBody::Rx { .. }));
        if records.len() >= count {
            return records;
        }
        assert!(Instant::now() < deadline, "only {} arrived", records.len());
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn text(record: &Record) -> String {
    match &record.body {
        RecordBody::Rx { data, .. } => data.text().into_owned(),
        _ => String::new(),
    }
}

fn start(id: &str, partner_only: bool) -> (SessionManager, Samples, RunningSample) {
    let (manager, samples) = (SessionManager::default(), Samples::default());
    let started = samples.start(&manager, id, partner_only).unwrap().unwrap();
    (manager, samples, started)
}

fn stop(manager: &SessionManager, samples: &Samples, id: &str) {
    assert_eq!(samples.list(manager).len(), 1);
    assert!(samples.stop(manager, id).unwrap());
    assert!(manager.list().is_empty(), "sessions are left");
    assert!(samples.list(manager).is_empty());
    assert!(!samples.stop(manager, id).unwrap());
}

#[test]
fn tcp_client_and_server_talk() {
    let (manager, samples, sample) = start("tcp-request-response", false);
    let asked = received(&session(&manager, &sample, "server"), 1);
    assert_eq!(text(&asked[0]), "READ temperature");
    let answer = received(&session(&manager, &sample, "client"), 1);
    assert!(text(&answer[0]).starts_with("server: temperature = "));
    stop(&manager, &samples, "tcp-request-response");
}

#[test]
fn the_other_tcp_scenarios_talk_too() {
    let (manager, samples, sample) = start("tcp-heartbeat", false);
    let beat = received(&session(&manager, &sample, "client"), 1);
    assert!(text(&beat[0]).starts_with("HEARTBEAT"));
    stop(&manager, &samples, "tcp-heartbeat");

    let (manager, samples, sample) = start("tcp-framed", false);
    let answer = received(&session(&manager, &sample, "client"), 1);
    assert!(text(&answer[0]).starts_with("server: temperature = "));
    stop(&manager, &samples, "tcp-framed");
}

#[test]
fn a_udp_message_reaches_whom_it_is_meant_for() {
    for (id, roles) in [
        ("udp-unicast", &["receiver"][..]),
        ("udp-broadcast", &["receiver-1", "receiver-2"]),
        ("udp-multicast", &["receiver-1", "receiver-2"]),
    ] {
        let (manager, samples, sample) = start(id, false);
        assert_eq!(sample.sessions.len(), roles.len() + 1, "{id}");
        let first: Vec<_> = roles
            .iter()
            .map(|role| text(&received(&session(&manager, &sample, role), 1)[0]))
            .collect();
        assert!(first.iter().all(|t| *t == first[0]), "{id}: {first:?}");
        // The sender sees the answer of every receiver.
        let answers = received(&session(&manager, &sample, "sender"), roles.len());
        for role in roles {
            let who = role.replace('-', " ") + ":";
            assert!(answers.iter().any(|r| text(r).starts_with(&who)), "{id}");
        }
        stop(&manager, &samples, id);
    }
}

#[test]
fn dds_samples_arrive_with_their_values() {
    let _guard = DDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (manager, samples, sample) = start("dds-sensor", false);
    let display = session(&manager, &sample, "display");
    let record = received(&display, 1).remove(0);
    let RecordBody::Rx { dds, .. } = &record.body else {
        unreachable!()
    };
    let meta = dds.as_ref().expect("sample information");
    assert_eq!(meta.info.topic, "RoomClimate");
    assert!(meta.source_micros.is_some());
    let value: serde_json::Value = serde_json::from_str(&text(&record)).unwrap();
    assert_eq!(value["room"], "kitchen");
    stop(&manager, &samples, "dds-sensor");

    let (manager, samples, sample) = start("dds-robot", false);
    let state = received(&session(&manager, &sample, "control-room"), 2).remove(1);
    let value: serde_json::Value = serde_json::from_str(&text(&state)).unwrap();
    assert!(value["position"]["x_m"].is_number(), "{value}");
    assert!(value["battery"]["cell_volts"].is_array(), "{value}");
    let order = received(&session(&manager, &sample, "robot"), 1).remove(0);
    assert!(text(&order).contains("AUTOMATIC"));
    stop(&manager, &samples, "dds-robot");
}

#[test]
fn the_first_side_can_be_played_by_the_user() {
    let _guard = DDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for info in SAMPLES {
        let (manager, samples, sample) = start(info.id, true);
        let mine = manager.open(sample.profile.clone().unwrap()).unwrap();
        if info.id == "tcp-heartbeat" {
            assert!(text(&received(&mine, 1)[0]).starts_with("HEARTBEAT"));
        } else if info.transport != "dds" {
            mine.try_submit(SendRequest::text("hello")).unwrap();
            assert!(text(&received(&mine, 1)[0]).ends_with("got \"hello\""));
        } else {
            received(&mine, 1);
        }
        // Stopping the sample leaves the session of the user alone.
        samples.stop(&manager, info.id).unwrap();
        let left: Vec<_> = manager.list().into_iter().map(|s| s.id).collect();
        assert_eq!(left, [mine.id().clone()], "{}", info.id);
        manager.close(mine.id().as_str()).unwrap();
    }
}

#[test]
fn starting_twice_returns_the_same_and_a_closed_side_ends_the_sample() {
    let (manager, samples, first) = start("udp-unicast", false);
    let again = samples.start(&manager, "udp-unicast", false).unwrap();
    assert_eq!(again.unwrap().sessions, first.sessions);
    assert!(samples.start(&manager, "nope", false).unwrap().is_none());
    manager.close(&first.sessions[0].session_id).unwrap();
    assert!(samples.list(&manager).is_empty());
    assert!(manager.list().is_empty());
}

#[test]
fn samples_stay_on_this_computer() {
    let _guard = DDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for info in SAMPLES {
        let (manager, samples, _) = start(info.id, false);
        for session in manager.list() {
            match session.profile {
                Profile::DdsTopics(topics) => assert!(topics.local_only),
                Profile::Udp {
                    multicast,
                    interface,
                    target,
                    ..
                } => {
                    let local = interface.is_some_and(|ip| {
                        ip.parse::<std::net::IpAddr>()
                            .is_ok_and(|ip| ip.is_loopback())
                    });
                    let is_loopback_target = target
                        .parse::<std::net::SocketAddr>()
                        .is_ok_and(|a| a.ip().is_loopback());
                    assert!(is_loopback_target || local, "{target}");
                    assert!(multicast.is_empty() || local);
                }
                Profile::Tcp { bind, target, .. } => {
                    let addr: std::net::SocketAddr = bind.or(target).unwrap().parse().unwrap();
                    assert!(addr.ip().is_loopback());
                }
                Profile::Dds { .. } => unreachable!(),
            }
        }
        samples.stop(&manager, info.id).unwrap();
    }
}

#[test]
fn a_topic_profile_survives_json_without_its_documents() {
    let text = r#"{"transport":"dds","documents":[{"name":"a.xml","content":"<dds/>"}],
        "local_only":true,"topics":[{"topic":"T","direction":"publish","qos":"L::P"}]}"#;
    let profile: Profile = serde_json::from_str(text).unwrap();
    let back = serde_json::to_value(&profile).unwrap();
    assert_eq!(back["transport"], "dds");
    assert_eq!(back["documents"][0], serde_json::json!({"name": "a.xml"}));
    assert_eq!(back["topics"][0]["direction"], "publish");
    // Without topics it is the form with a participant, as before.
    let old = r#"{"transport":"dds","xml":"a.xml","participant":"P","writer":"W","reader":""}"#;
    assert!(matches!(
        serde_json::from_str(old).unwrap(),
        Profile::Dds { .. }
    ));
}

/// The scenario steps the UI loads for the DDS samples (see `samples.js`) run on a live sample:
/// the control room publishes orders as JSON to a topic and the robot state follows, including
/// both multi-step loop repeat and single-step publish repeat.
#[test]
fn the_dds_scenarios_run_on_their_samples() {
    let _guard = DDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use sf_app::scenario::{MatchMode, Scenario, ScenarioRun, SendMode, Step};
    let expect = |topic: &str, pattern: &str| Step::Expect {
        mode: MatchMode::Text,
        pattern: pattern.into(),
        timeout: 8000,
        from: String::new(),
        topic: topic.into(),
    };
    let order = |number: u32, mode: &str, x: f64, y: f64, repeat: u32, interval_ms: u64| {
        Step::Send {
            mode: SendMode::Json,
            payload: format!(
                r#"{{"order_number":{number},"mode":"{mode}","destination":{{"x_m":{x},"y_m":{y},"heading_deg":0.0}}}}"#
            ),
            to: "RobotOrder".into(),
            checksum: None,
            repeat,
            interval_ms,
        }
    };
    let run = |session: SessionHandle, name: &str, steps: Vec<Step>| {
        let report = ScenarioRun::start(
            session,
            Scenario {
                name: name.into(),
                proto: Some("dds".into()),
                steps,
            },
        )
        .unwrap()
        .wait(WAIT);
        assert_eq!(
            format!("{:?}", report.status),
            "Passed",
            "{name}: {:?}",
            report.steps
        );
        report
    };

    let (manager, samples, sample) = start("dds-sensor", false);
    let report = run(
        session(&manager, &sample, "display"),
        "sensor",
        vec![
            expect("RoomClimate", "temperature_c"),
            Step::Delay { ms: 200 },
            Step::Loop {
                count: 2,
                steps: 2,
                interval_ms: 50,
            },
        ],
    );
    assert_eq!(report.steps[0].runs, 2);
    stop(&manager, &samples, "dds-sensor");

    let (manager, samples, sample) = start("dds-robot", false);
    let report = run(
        session(&manager, &sample, "control-room"),
        "robot",
        vec![
            expect("RobotState", "robot-1"),
            order(900, "AUTOMATIC", 3.0, 2.0, 2, 80),
            expect("RobotState", "AUTOMATIC"),
            order(901, "PARKED", 0.0, 0.0, 3, 80),
            expect("RobotState", "PARKED"),
        ],
    );
    assert!(report.steps[1].elapsed_ms >= 70);
    assert!(report.steps[3].elapsed_ms >= 150);
    stop(&manager, &samples, "dds-robot");
}

/// DDS scenario multi-step loop and single-step repeat on a dedicated domain (isolated from sample domains).
#[test]
fn dds_scenario_loop_and_repeat_work_on_isolated_domain() {
    use sf_app::{
        samples::document,
        scenario::{MatchMode, Scenario, ScenarioRun, SendMode, Step},
        Direction, DocumentRef, TopicChoice, TopicsProfile,
    };
    let manager = SessionManager::default();
    let profile = Profile::DdsTopics(TopicsProfile {
        documents: ["robot_topics.xml", "robot_qos.xml"]
            .iter()
            .map(|name| DocumentRef {
                name: (*name).to_owned(),
                content: document(name).map(str::to_owned),
            })
            .collect(),
        domain: Some(97),
        local_only: true,
        network: None,
        topics: vec![TopicChoice {
            topic: "RobotOrder".into(),
            direction: Direction::Both,
            ..TopicChoice::default()
        }],
    });
    let sess = manager.open(profile).unwrap();
    let deadline = Instant::now() + WAIT;
    while sess.info().endpoints.iter().all(|ep| ep.matched == 0) {
        assert!(Instant::now() < deadline, "DDS loopback did not match");
        std::thread::sleep(Duration::from_millis(50));
    }
    let payload = r#"{"order_number":42,"mode":"AUTOMATIC","destination":{"x_m":1.0,"y_m":2.0,"heading_deg":0.0}}"#;
    let report = ScenarioRun::start(
        sess.clone(),
        Scenario {
            name: "dds-loop".into(),
            proto: Some("dds".into()),
            steps: vec![
                Step::Send {
                    mode: SendMode::Json,
                    payload: payload.into(),
                    to: "RobotOrder".into(),
                    checksum: None,
                    repeat: 2,
                    interval_ms: 50,
                },
                Step::Expect {
                    mode: MatchMode::Text,
                    pattern: "\"order_number\":42".into(),
                    timeout: 4000,
                    from: String::new(),
                    topic: "RobotOrder".into(),
                },
                Step::Loop {
                    count: 3,
                    steps: 2,
                    interval_ms: 40,
                },
            ],
        },
    )
    .unwrap()
    .wait(WAIT);
    assert_eq!(
        format!("{:?}", report.status),
        "Passed",
        "{:?}",
        report.steps
    );
    assert_eq!(report.steps[0].runs, 3);
    assert_eq!(report.steps[1].runs, 3);
    assert_eq!(report.steps[2].runs, 3);
    manager.close(sess.id().as_str()).unwrap();
}
