//! Samples that run at once on one computer: both ends and the traffic between them.
//!
//! Everything uses the loopback adapter, so no other computer sees it. Besides the whole sample,
//! only its other side can be started, for somebody who wants to be the first one.

use crate::{
    manager::{Record, RecordBody, SendRequest, SessionHandle, SessionManager},
    scenario::{MatchMode, SendMode, Step},
    Direction, DocumentRef, Profile, TcpFraming, TcpRole, TopicChoice, TopicsProfile,
};
use serde::Serialize;
use serde_json::{json, Value};
use sf_core::Result;
use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

const EVERYONE: Ipv4Addr = Ipv4Addr::new(127, 255, 255, 255);
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 1);
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// How soon the threads of a sample notice that it was stopped.
const TICK: Duration = Duration::from_millis(50);

/// The documents of the DDS samples, for when their files are not on this computer.
const DOCUMENTS: [(&str, &str); 4] = [
    (
        "sensor_topics.xml",
        include_str!("../../../docs/samples/sensor_topics.xml"),
    ),
    (
        "sensor_qos.xml",
        include_str!("../../../docs/samples/sensor_qos.xml"),
    ),
    (
        "robot_topics.xml",
        include_str!("../../../docs/samples/robot_topics.xml"),
    ),
    (
        "robot_qos.xml",
        include_str!("../../../docs/samples/robot_qos.xml"),
    ),
];

pub fn document(name: &str) -> Option<&'static str> {
    let found = DOCUMENTS.iter().find(|(known, _)| *known == name);
    found.map(|(_, content)| *content)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SampleInfo {
    pub id: &'static str,
    pub transport: &'static str,
    /// What it shows, in one line.
    pub about: &'static str,
    pub documents: &'static [&'static str],
}

pub const SAMPLES: [SampleInfo; 8] = [
    SampleInfo {
        id: "tcp-request-response",
        transport: "tcp",
        about: "A client asks once a second and a server on this computer answers.",
        documents: &[],
    },
    SampleInfo {
        id: "tcp-heartbeat",
        transport: "tcp",
        about: "A server pushes a heartbeat every second without being asked; the client only listens.",
        documents: &[],
    },
    SampleInfo {
        id: "tcp-framed",
        transport: "tcp",
        about: "Same questions and answers, but every message carries a 2-byte length instead of a line end.",
        documents: &[],
    },
    SampleInfo {
        id: "udp-unicast",
        transport: "udp",
        about: "One sender, one receiver: only the address it is sent to gets the message.",
        documents: &[],
    },
    SampleInfo {
        id: "udp-broadcast",
        transport: "udp",
        about: "One sender, two receivers: everyone on the port gets the same message.",
        documents: &[],
    },
    SampleInfo {
        id: "udp-multicast",
        transport: "udp",
        about: "One sender, two members: those who joined the group get the same message.",
        documents: &[],
    },
    SampleInfo {
        id: "dds-sensor",
        transport: "dds",
        about: "A room sensor publishes one simple topic every second and a display subscribes.",
        documents: &["sensor_topics.xml", "sensor_qos.xml"],
    },
    SampleInfo {
        id: "dds-robot",
        transport: "dds",
        about: "A robot and a control room exchange two topics with nested types, enums and lists, reliably and with the last states kept for late subscribers.",
        documents: &["robot_topics.xml", "robot_qos.xml"],
    },
];

/// Runnable verification scenario steps for a built-in sample (single source of truth for UI,
/// CLI, and MCP).
pub fn sample_steps(id: &str) -> Vec<Step> {
    let send =
        |mode: SendMode, payload: &str, to: &str, repeat: u32, interval_ms: u64| Step::Send {
            mode,
            payload: payload.into(),
            to: to.into(),
            checksum: None,
            repeat,
            interval_ms,
        };
    let expect = |pattern: &str, timeout: u64, from: &str, topic: &str| Step::Expect {
        mode: MatchMode::Text,
        pattern: pattern.into(),
        timeout,
        from: from.into(),
        topic: topic.into(),
    };
    let robot_order = |n: u64, mode: &str, x: f64, y: f64, repeat: u32, interval_ms: u64| {
        let payload = serde_json::to_string_pretty(&json!({
            "order_number": n,
            "mode": mode,
            "destination": { "x_m": x, "y_m": y, "heading_deg": 0.0 }
        }))
        .unwrap_or_default();
        Step::Send {
            mode: SendMode::Json,
            payload,
            to: "RobotOrder".into(),
            checksum: None,
            repeat,
            interval_ms,
        }
    };

    match id {
        "tcp-request-response" => vec![
            send(SendMode::Text, "READ temperature", "", 0, 0),
            expect("temperature", 2000, "", ""),
            Step::Loop {
                count: 3,
                steps: 2,
                interval_ms: 0,
            },
            send(SendMode::Text, "hello", "", 0, 0),
            expect("got \"hello\"", 2000, "", ""),
        ],
        "tcp-heartbeat" => vec![
            expect("HEARTBEAT", 3000, "", ""),
            expect("HEARTBEAT", 3000, "", ""),
            send(SendMode::Text, "ack", "", 0, 0),
            expect("got \"ack\"", 2000, "", ""),
        ],
        "tcp-framed" => vec![
            send(SendMode::Text, "READ temperature", "", 0, 0),
            expect("temperature", 2000, "", ""),
            send(SendMode::Hex, "68 69", "", 0, 0),
            expect("got \"hi\"", 2000, "", ""),
        ],
        "udp-unicast" => vec![
            send(SendMode::Text, "ping", "", 3, 300),
            expect("got \"ping\"", 2000, "127.0.0.1", ""),
            Step::Loop {
                count: 3,
                steps: 1,
                interval_ms: 0,
            },
            send(SendMode::Hex, "70 6F 6E 67", "", 0, 0),
            expect("got \"pong\"", 2000, "", ""),
        ],
        "udp-broadcast" => vec![
            send(SendMode::Text, "hello all", "", 0, 0),
            expect("got \"hello all\"", 2000, "", ""),
            Step::Loop {
                count: 2,
                steps: 1,
                interval_ms: 0,
            },
        ],
        "udp-multicast" => vec![
            send(SendMode::Text, "hello group", "", 0, 0),
            expect("got \"hello group\"", 2000, "", ""),
            Step::Loop {
                count: 2,
                steps: 1,
                interval_ms: 0,
            },
        ],
        "dds-sensor" => vec![
            expect("temperature_c", 4000, "", "RoomClimate"),
            Step::Delay { ms: 300 },
            Step::Loop {
                count: 3,
                steps: 2,
                interval_ms: 100,
            },
        ],
        "dds-robot" => vec![
            expect("robot-1", 4000, "", "RobotState"),
            robot_order(900, "AUTOMATIC", 3.0, 2.0, 0, 0),
            expect("AUTOMATIC", 4000, "", "RobotState"),
            Step::Loop {
                count: 2,
                steps: 2,
                interval_ms: 200,
            },
            robot_order(901, "PARKED", 0.0, 0.0, 3, 400),
            expect("PARKED", 4000, "", "RobotState"),
        ],
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SampleSession {
    /// Such as `client` or `receiver-2`.
    pub role: &'static str,
    pub session_id: String,
}

/// A sample that was started.
#[derive(Debug, Clone, Serialize)]
pub struct RunningSample {
    pub id: &'static str,
    /// Only the other side runs; `profile` is for the side that is left.
    pub partner_only: bool,
    pub sessions: Vec<SampleSession>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Profile>,
}

struct Running {
    info: RunningSample,
    handles: Vec<SessionHandle>,
    stop: Arc<AtomicBool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The samples that run now, shared by every client.
#[derive(Default)]
pub struct Samples {
    running: Mutex<Vec<Running>>,
}

/// Collects the sessions of a sample while it starts.
struct Cast<'a> {
    manager: &'a SessionManager,
    id: &'static str,
    sessions: Vec<(&'static str, SessionHandle)>,
    stop: Arc<AtomicBool>,
    /// For the side that is not started.
    profile: Option<Profile>,
}

impl Cast<'_> {
    fn open(&mut self, role: &'static str, profile: Profile) -> Result<SessionHandle> {
        let label = format!("{}/{role}", self.id);
        let session = self.manager.open_for(profile, Some(label))?;
        self.sessions.push((role, session.clone()));
        Ok(session)
    }

    /// Runs `turn` every `period` until the sample stops or the session ends.
    fn every(
        &self,
        session: SessionHandle,
        period: Duration,
        mut turn: impl FnMut(u64) -> SendRequest + Send + 'static,
    ) -> Result<()> {
        let stop = self.stop.clone();
        thread::Builder::new()
            .name(format!("sample-{}", self.id))
            .spawn(move || {
                let mut next = Instant::now();
                let mut n = 0;
                while !stop.load(Ordering::Relaxed) && !session.is_closed() {
                    if Instant::now() < next {
                        thread::sleep(TICK);
                        continue;
                    }
                    next += period;
                    n += 1;
                    // A refused message is in the log of the session, where it can be seen.
                    let _ = session.try_submit(turn(n));
                }
            })?;
        Ok(())
    }

    /// Answers what a session receives.
    fn answer(
        &self,
        session: SessionHandle,
        mut turn: impl FnMut(&str) -> Option<String> + Send + 'static,
    ) -> Result<()> {
        self.listen(session.clone(), move |record| {
            let RecordBody::Rx { source, data, .. } = &record.body else {
                return;
            };
            if let Some(answer) = turn(&data.text()) {
                let mut request = SendRequest::text(answer);
                request.to = Some(source.clone());
                let _ = session.try_submit(request);
            }
        })
    }

    fn listen(
        &self,
        session: SessionHandle,
        mut each: impl FnMut(&Record) + Send + 'static,
    ) -> Result<()> {
        let stop = self.stop.clone();
        thread::Builder::new()
            .name(format!("sample-{}", self.id))
            .spawn(move || {
                let mut cursor = 0;
                while !stop.load(Ordering::Relaxed) {
                    let page = session.wait(cursor, 64, TICK);
                    for record in &page.records {
                        cursor = record.seq;
                        each(record);
                    }
                    if page.closed && page.records.is_empty() {
                        break;
                    }
                }
            })?;
        Ok(())
    }
}

impl Samples {
    fn lock(&self) -> MutexGuard<'_, Vec<Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Running samples. One whose session was closed by somebody counts as stopped.
    pub fn list(&self, manager: &SessionManager) -> Vec<RunningSample> {
        let mut running = self.lock();
        let (alive, ended): (Vec<_>, Vec<_>) = running
            .drain(..)
            .partition(|r| !r.handles.iter().any(SessionHandle::is_closed));
        *running = alive;
        let list = running.iter().map(|r| r.info.clone()).collect();
        drop(running);
        for sample in ended {
            let _ = close(manager, sample);
        }
        list
    }

    /// Starts a sample, or returns the one that runs. `None` means there is no such sample.
    /// With `partner_only` the first side is left to the caller. Blocks.
    pub fn start(
        &self,
        manager: &SessionManager,
        id: &str,
        partner_only: bool,
    ) -> Result<Option<RunningSample>> {
        let Some(sample) = SAMPLES.iter().find(|s| s.id == id) else {
            return Ok(None);
        };
        let known = self.list(manager).into_iter().find(|r| r.id == id);
        if let Some(known) = known {
            if known.partner_only == partner_only {
                return Ok(Some(known));
            }
            self.stop(manager, id)?;
        }
        // Held while starting, so that two clients do not start it twice.
        let mut running = self.lock();
        if let Some(known) = running.iter().find(|r| r.info.id == id) {
            return Ok(Some(known.info.clone()));
        }
        let mut cast = Cast {
            manager,
            id: sample.id,
            sessions: Vec::new(),
            stop: Arc::default(),
            profile: None,
        };
        let started = match sample.id {
            "tcp-request-response" => tcp(&mut cast, partner_only, Talk::Poll),
            "tcp-heartbeat" => tcp(&mut cast, partner_only, Talk::Heartbeat),
            "tcp-framed" => tcp(&mut cast, partner_only, Talk::Framed),
            "udp-unicast" => udp(&mut cast, partner_only, Reach::One),
            "udp-broadcast" => udp(&mut cast, partner_only, Reach::Everyone),
            "udp-multicast" => udp(&mut cast, partner_only, Reach::Group),
            "dds-sensor" => sensor(&mut cast, partner_only),
            _ => robot(&mut cast, partner_only),
        };
        let sample = Running {
            info: RunningSample {
                id: sample.id,
                partner_only,
                sessions: cast
                    .sessions
                    .iter()
                    .map(|(role, session)| SampleSession {
                        role,
                        session_id: session.id().to_string(),
                    })
                    .collect(),
                profile: cast.profile,
            },
            handles: cast.sessions.into_iter().map(|(_, s)| s).collect(),
            stop: cast.stop,
        };
        if let Err(e) = started {
            drop(running);
            let _ = close(manager, sample);
            return Err(e);
        }
        let info = sample.info.clone();
        running.push(sample);
        Ok(Some(info))
    }

    /// Closes the sessions of a sample and forgets them. Returns whether it was running. Blocks.
    pub fn stop(&self, manager: &SessionManager, id: &str) -> Result<bool> {
        let mut running = self.lock();
        let Some(index) = running.iter().position(|r| r.info.id == id) else {
            return Ok(false);
        };
        let sample = running.remove(index);
        drop(running);
        close(manager, sample)?;
        Ok(true)
    }
}

fn close(manager: &SessionManager, sample: Running) -> Result<()> {
    sample.stop.store(true, Ordering::Relaxed);
    let mut result = Ok(());
    // The one that started talking first.
    for session in sample.info.sessions.iter().rev() {
        result = manager.close(&session.session_id).map(drop).and(result);
    }
    result
}

fn any_port() -> SocketAddr {
    (LOCAL, 0).into()
}

/// Something that moves a little from one to the next, for values that look alive.
fn wave(n: u64, period: f64, low: f64, high: f64) -> f64 {
    let turn = (n as f64 / period * std::f64::consts::TAU).sin();
    let value = low + (high - low) * (turn + 1.0) / 2.0;
    (value * 10.0).round() / 10.0
}

fn answer_to(who: &'static str) -> impl FnMut(&str) -> Option<String> + Send {
    let mut n = 0;
    move |question| {
        n += 1;
        Some(match question.trim() {
            "READ temperature" => {
                format!("{who}: temperature = {:.1} C", wave(n, 20.0, 19.0, 24.0))
            }
            other => format!("{who}: got \"{other}\""),
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Talk {
    /// The client asks, the server answers.
    Poll,
    /// The server speaks on its own.
    Heartbeat,
    /// As `Poll`, with a length in front of every message.
    Framed,
}

fn tcp(cast: &mut Cast<'_>, partner_only: bool, talk: Talk) -> Result<()> {
    let framing = if talk == Talk::Framed {
        TcpFraming::Len2be
    } else {
        TcpFraming::Lf
    };
    let server = cast.open(
        "server",
        Profile::Tcp {
            role: TcpRole::Server,
            target: None,
            framing,
            bind: Some(any_port().to_string()),
        },
    )?;
    if talk == Talk::Heartbeat {
        cast.every(server.clone(), Duration::from_secs(1), |n| {
            SendRequest::text(format!("HEARTBEAT {n} uptime={n}s"))
        })?;
    }
    cast.answer(server.clone(), answer_to("server"))?;
    let client = Profile::Tcp {
        role: TcpRole::Client,
        target: server.local_addr().map(|a| a.to_string()),
        framing,
        bind: None,
    };
    if partner_only {
        cast.profile = Some(client);
        return Ok(());
    }
    let client = cast.open("client", client)?;
    if talk == Talk::Heartbeat {
        return Ok(());
    }
    cast.every(client, Duration::from_secs(1), |_| {
        SendRequest::text("READ temperature")
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Reach {
    One,
    Everyone,
    Group,
}

fn udp(cast: &mut Cast<'_>, partner_only: bool, reach: Reach) -> Result<()> {
    let (roles, names): (&[&'static str], _) = if reach == Reach::One {
        (&["receiver"], ["receiver", ""])
    } else {
        (&["receiver-1", "receiver-2"], ["receiver 1", "receiver 2"])
    };
    // Several receivers need the same port, so a free one is looked up before.
    let port = match reach {
        Reach::One => 0,
        _ => UdpSocket::bind((LOCAL, 0))?.local_addr()?.port(),
    };
    let nobody = SocketAddr::from((LOCAL, 9));
    let profile = |bind: SocketAddr, target: SocketAddr| Profile::Udp {
        bind: bind.to_string(),
        target: target.to_string(),
        multicast: vec![],
        interface: (reach == Reach::Group).then_some(LOCAL.to_string()),
        broadcast: reach == Reach::Everyone,
    };
    let mut target = nobody;
    for (role, name) in roles.iter().copied().zip(names) {
        let mut receiver = match reach {
            Reach::One => profile(any_port(), nobody),
            Reach::Everyone => {
                target = (EVERYONE, port).into();
                let bind = sf_udp::broadcast_receiver(LOCAL, EVERYONE, port);
                profile(bind, target)
            }
            Reach::Group => {
                target = (GROUP, port).into();
                // The group itself where that works; Windows filters by the adapter.
                let ip = if cfg!(windows) { LOCAL } else { GROUP };
                profile((ip, port).into(), target)
            }
        };
        if let (Profile::Udp { multicast, .. }, Reach::Group) = (&mut receiver, reach) {
            multicast.push(GROUP);
        }
        let receiver = cast.open(role, receiver)?;
        if let (Reach::One, Some(local)) = (reach, receiver.local_addr()) {
            target = local;
        }
        cast.answer(receiver, answer_to(name))?;
    }
    let sender = profile(any_port(), target);
    if partner_only {
        cast.profile = Some(sender);
        return Ok(());
    }
    let sender = cast.open("sender", sender)?;
    cast.every(sender, Duration::from_secs(1), move |n| {
        SendRequest::text(match reach {
            Reach::One => format!("position {n}"),
            Reach::Everyone => format!("announcement {n} for everyone"),
            Reach::Group => format!("news {n} for the group"),
        })
    })
}

fn dds(documents: [&str; 2], topics: &[(&str, Direction)]) -> Profile {
    Profile::DdsTopics(TopicsProfile {
        documents: documents
            .iter()
            .map(|name| DocumentRef {
                name: (*name).to_owned(),
                content: document(name).map(str::to_owned),
            })
            .collect(),
        domain: None,
        local_only: true,
        network: None,
        topics: topics
            .iter()
            .map(|(topic, direction)| TopicChoice {
                topic: (*topic).to_owned(),
                direction: *direction,
                ..TopicChoice::default()
            })
            .collect(),
    })
}

fn publish(topic: &str, sample: Value) -> SendRequest {
    SendRequest {
        json: Some(sample),
        to: Some(topic.to_owned()),
        ..SendRequest::default()
    }
}

fn sensor(cast: &mut Cast<'_>, partner_only: bool) -> Result<()> {
    let documents = ["sensor_topics.xml", "sensor_qos.xml"];
    const TOPIC: &str = "RoomClimate";
    if partner_only {
        cast.profile = Some(dds(documents, &[(TOPIC, Direction::Both)]));
    } else {
        cast.open("display", dds(documents, &[(TOPIC, Direction::Subscribe)]))?;
    }
    let sensor = cast.open("sensor", dds(documents, &[(TOPIC, Direction::Publish)]))?;
    cast.every(sensor, Duration::from_secs(1), |n| {
        publish(
            TOPIC,
            json!({
                "sequence": n,
                "room": "kitchen",
                "temperature_c": wave(n, 30.0, 19.0, 24.0),
                "humidity_percent": wave(n, 47.0, 40.0, 60.0),
                "window_open": n % 20 >= 15,
            }),
        )
    })
}

/// What the robot does; orders change it and the state tells it.
struct Robot {
    mode: String,
    at: (f64, f64),
    goal: (f64, f64),
    charge: f64,
}

impl Robot {
    fn step(&mut self, n: u64) -> Value {
        let (dx, dy) = (self.goal.0 - self.at.0, self.goal.1 - self.at.1);
        let distance = dx.hypot(dy);
        let driving = self.mode != "PARKED" && distance > 0.01;
        if driving {
            let part = (1.5 / distance).min(1.0);
            self.at = (self.at.0 + dx * part, self.at.1 + dy * part);
            self.charge = (self.charge - 0.5).max(5.0);
        } else {
            self.charge = (self.charge + 1.0).min(100.0);
        }
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let mut notices = vec![];
        if !driving {
            notices.push(json!({"severity": "INFO", "text": "waiting for an order"}));
        }
        if self.charge < 30.0 {
            notices.push(json!({"severity": "WARNING", "text": "battery is low"}));
        }
        json!({
            "sequence": n,
            "robot_name": "robot-1",
            "mode": self.mode,
            "position": {
                "x_m": round(self.at.0),
                "y_m": round(self.at.1),
                "heading_deg": if driving { round(dy.atan2(dx).to_degrees()) } else { 0.0 },
            },
            "battery": {
                "charge_percent": self.charge as u8,
                "charging": !driving,
                "cell_volts": [4.0, 4.0, 3.9, 4.0],
            },
            "notices": notices,
        })
    }
}

fn robot(cast: &mut Cast<'_>, partner_only: bool) -> Result<()> {
    let documents = ["robot_topics.xml", "robot_qos.xml"];
    let (state, order) = ("RobotState", "RobotOrder");
    let robot = cast.open(
        "robot",
        dds(
            documents,
            &[(state, Direction::Publish), (order, Direction::Subscribe)],
        ),
    )?;
    let shared = Arc::new(Mutex::new(Robot {
        mode: "PARKED".into(),
        at: (0.0, 0.0),
        goal: (0.0, 0.0),
        charge: 80.0,
    }));
    let ordered = shared.clone();
    cast.listen(robot.clone(), move |record| {
        let RecordBody::Rx { data, .. } = &record.body else {
            return;
        };
        let sample: Value = serde_json::from_slice(data.bytes()).unwrap_or_default();
        let number = |name: &str| sample["destination"][name].as_f64().unwrap_or_default();
        let mut robot = ordered.lock().unwrap_or_else(|e| e.into_inner());
        robot.goal = (number("x_m"), number("y_m"));
        robot.mode = sample["mode"].as_str().unwrap_or("PARKED").to_owned();
    })?;
    cast.every(robot, Duration::from_secs(1), move |n| {
        let mut robot = shared.lock().unwrap_or_else(|e| e.into_inner());
        publish("RobotState", robot.step(n))
    })?;
    let control = dds(
        documents,
        &[(state, Direction::Subscribe), (order, Direction::Publish)],
    );
    if partner_only {
        cast.profile = Some(control);
        return Ok(());
    }
    let control = cast.open("control-room", control)?;
    cast.every(control, Duration::from_secs(5), |n| {
        let places = [(6.0, 0.0), (6.0, 4.0), (0.0, 4.0), (0.0, 0.0)];
        let (x, y) = places[(n % 4) as usize];
        publish(
            "RobotOrder",
            json!({
                "order_number": n,
                "mode": "AUTOMATIC",
                "destination": {"x_m": x, "y_m": y, "heading_deg": 0.0},
            }),
        )
    })
}
