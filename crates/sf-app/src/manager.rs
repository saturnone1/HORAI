//! Server-owned sessions that any number of clients can watch and drive.
//!
//! Every session has one worker thread that owns the transport and one ordered, bounded log
//! holding everything that happened (sent, received, rejected, status). Subscribers keep only a
//! cursor into that log, so a slow reader never holds back the session or another reader: it
//! learns how many events it missed and continues.

use crate::{
    filter::Filter,
    frame::Frame,
    packet::{self, Block, Checksum, Packet, Span},
    parse_hex,
    scenario::compact_json,
    Data, Profile, SampleMeta, Session, SessionEvent, TopicsView,
};
use serde::{Deserialize, Serialize};
use sf_core::{Error, Result, Side, Status};
use std::{
    collections::{HashSet, VecDeque},
    fmt,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot, watch};

/// Commands waiting for the worker before `submit` waits or `try_submit` reports `Busy`.
const COMMAND_QUEUE: usize = 64;
/// Commands handled, and events recorded, before the worker looks at the other side.
const BATCH: usize = 64;
/// Records handed to a subscriber at once.
const PAGE: usize = 256;
/// Payload bytes after which a frame page ends early, because JSON multiplies them.
const FRAME_PAGE_BYTES: usize = 4 << 20;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Unique across server restarts, so a stale id never reaches an unrelated session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ManagerConfig {
    /// Sessions kept at once. The oldest ended ones make room for new ones.
    pub max_sessions: usize,
    /// Records kept per session.
    pub max_records: usize,
    /// Approximate bytes kept per session. The newest record is always kept.
    pub max_bytes: usize,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            max_sessions: 64,
            max_records: 10_000,
            max_bytes: 64 << 20,
        }
    }
}

/// One entry of a session log. `seq` starts at 1 and has no gaps.
#[derive(Debug, Serialize)]
pub struct Record {
    pub seq: u64,
    /// Unix time in milliseconds.
    pub millis: u64,
    #[serde(flatten)]
    pub body: RecordBody,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecordBody {
    Tx {
        req_id: String,
        /// Running number of sent messages.
        count: u64,
        /// Explicit destination; `None` means the target in the profile.
        to: Option<String>,
        /// Preserve binary input even if all its bytes happen to be printable.
        #[serde(skip)]
        binary: bool,
        /// Blocks and checksum of a built packet.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        spans: Vec<Span>,
        #[serde(flatten)]
        data: Data,
    },
    Rx {
        /// Running number of received messages.
        count: u64,
        source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        dds: Option<SampleMeta>,
        #[serde(flatten)]
        data: Data,
    },
    /// The command was not sent. The session continues.
    Rejected {
        req_id: String,
        reason: String,
    },
    Status {
        status: Status,
    },
    /// Always the last record. `reason` is `None` when the close was requested.
    Closed {
        reason: Option<String>,
    },
}

impl Record {
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>()
            + match &self.body {
                RecordBody::Tx {
                    req_id,
                    to,
                    data,
                    spans,
                    ..
                } => {
                    let names: usize = spans.iter().map(|s| s.name.len()).sum();
                    req_id.len()
                        + to.as_ref().map_or(0, String::len)
                        + data.bytes().len()
                        + names
                        + std::mem::size_of_val(spans.as_slice())
                }
                RecordBody::Rx { source, data, .. } => source.len() + data.bytes().len(),
                RecordBody::Rejected { req_id, reason } => req_id.len() + reason.len(),
                RecordBody::Status { .. } | RecordBody::Closed { .. } => 0,
            }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub tx: u64,
    pub tx_bytes: u64,
    pub rx: u64,
    pub rx_bytes: u64,
    pub rejected: u64,
    pub warnings: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    Active,
    Closed,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub profile: Profile,
    pub local: Option<SocketAddr>,
    pub state: SessionState,
    /// Why the session ended on its own.
    pub error: Option<String>,
    pub created_millis: u64,
    pub stats: Stats,
    /// Who is connected. Only TCP knows; a server can send to one of them with `to`.
    pub peers: Vec<String>,
    /// Publishers and subscribers of a DDS session by topic, once something is known of them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<EndpointState>,
    /// The sample that opened it, as `sample/role`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<String>,
    /// Oldest record still readable; 0 when nothing was recorded yet.
    pub first_seq: u64,
    pub last_seq: u64,
}

/// How one side of a topic is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointState {
    pub topic: String,
    pub side: Side,
    /// Matched subscribers of a publisher, or the other way round.
    pub matched: u32,
    /// Peers with this topic whose QoS does not fit, and the policies that do not.
    pub refused: u32,
    pub refused_policies: Vec<String>,
    pub deadline_missed: u32,
}

/// `{"req_id": "a1", "text": "..."}`, `{"json": ...}`, `{"hex": "48 65"}` or `{"blocks": [...]}`,
/// with optional `"checksum": "crc16m"` and `"to": "ip:port"`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SendRequest {
    /// Chosen by the caller to match the outcome; generated when absent. It must differ from
    /// the ids of commands still in flight in the same session.
    pub req_id: Option<String>,
    pub text: Option<String>,
    /// JSON text, checked and sent without insignificant whitespace but otherwise unchanged. Any
    /// value that is not a string is taken as the document itself.
    pub json: Option<serde_json::Value>,
    pub hex: Option<String>,
    pub blocks: Option<Vec<Block>>,
    /// Computed over the payload and appended to it.
    pub checksum: Option<Checksum>,
    pub to: Option<String>,
}

impl SendRequest {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }

    pub fn with_id(mut self, req_id: impl Into<String>) -> Self {
        self.req_id = Some(req_id.into());
        self
    }

    /// The payload this command sends.
    pub fn packet(&self) -> Result<Packet> {
        let mut bytes = match (&self.text, &self.json, &self.hex, &self.blocks) {
            (Some(text), None, None, None) => text.as_bytes().to_vec(),
            (None, Some(serde_json::Value::String(text)), None, None) => compact_json(text)
                .map_err(|e| Error::Codec(format!("invalid JSON: {e}")))?
                .into_bytes(),
            (None, Some(value), None, None) => value.to_string().into_bytes(),
            (None, None, Some(hex), None) => parse_hex(hex)?,
            (None, None, None, Some(blocks)) => {
                return packet::build(blocks, self.checksum)
                    .map_err(|e| Error::Codec(e.to_string()))
            }
            _ => {
                return Err(Error::Config(
                    "command needs exactly one of text, json, hex or blocks".into(),
                ))
            }
        };
        let mut spans = Vec::new();
        if self.checksum.is_some() {
            spans.push(Span {
                name: "Data".into(),
                offset: 0,
                len: bytes.len(),
            });
        }
        packet::attach(&mut bytes, &mut spans, self.checksum);
        Ok(Packet {
            data: bytes.into(),
            spans,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ack {
    pub req_id: String,
    /// Position of the matching `tx` record.
    pub seq: u64,
    pub count: u64,
    pub size: usize,
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("command queue is full")]
    Busy,
    #[error("req_id {0} is already in flight")]
    DuplicateRequest(String),
    #[error("session is closed")]
    Closed,
    /// `seq` is the position of the matching `rejected` record.
    #[error("{reason}")]
    Rejected { seq: u64, reason: String },
}

pub type Outcome = std::result::Result<Ack, SendError>;

/// Resolves to the outcome of one accepted command.
#[derive(Debug)]
pub struct Ticket {
    req_id: String,
    outcome: oneshot::Receiver<Outcome>,
    known: Option<Outcome>,
}

impl Ticket {
    pub fn req_id(&self) -> &str {
        &self.req_id
    }
    /// The outcome if it is already known.
    pub fn peek(&mut self) -> Option<&Outcome> {
        if self.known.is_none() {
            self.known = match self.outcome.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(oneshot::error::TryRecvError::Closed) => Some(Err(SendError::Closed)),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
        }
        self.known.as_ref()
    }
    pub async fn wait(self) -> Outcome {
        match self.known {
            Some(outcome) => outcome,
            None => self.outcome.await.unwrap_or(Err(SendError::Closed)),
        }
    }
    /// Like [`wait`](Self::wait) for plain threads. Panics inside an async runtime.
    pub fn blocking_wait(self) -> Outcome {
        match self.known {
            Some(outcome) => outcome,
            None => self
                .outcome
                .blocking_recv()
                .unwrap_or(Err(SendError::Closed)),
        }
    }
}

/// A slice of the log.
#[derive(Debug, Serialize)]
pub struct Page {
    pub records: Vec<Arc<Record>>,
    /// Records after the cursor that were already evicted.
    pub missed: u64,
    /// The session has ended; nothing follows `last_seq`.
    pub closed: bool,
    pub last_seq: u64,
}

/// Messages of a session that match a filter.
#[derive(Debug, Serialize)]
pub struct FramePage {
    pub frames: Vec<Frame>,
    /// Pass this as `after_seq` to continue.
    pub cursor: u64,
    /// Records after `after_seq` that were already evicted.
    pub missed: u64,
    /// The session has ended.
    pub closed: bool,
    /// There is more to read while `cursor` is below this.
    pub last_seq: u64,
}

struct Job {
    req_id: String,
    request: SendRequest,
    reply: oneshot::Sender<Outcome>,
}

#[derive(Default)]
struct Log {
    records: VecDeque<Arc<Record>>,
    bytes: usize,
    last_seq: u64,
    stats: Stats,
    in_flight: HashSet<String>,
    closed: bool,
    error: Option<String>,
    peers: Vec<String>,
    endpoints: Vec<EndpointState>,
}

impl Log {
    fn endpoint(&mut self, topic: &str, side: Side) -> &mut EndpointState {
        let known = |e: &EndpointState| e.topic == topic && e.side == side;
        let index = self.endpoints.iter().position(known).unwrap_or_else(|| {
            self.endpoints.push(EndpointState {
                topic: topic.to_owned(),
                side,
                matched: 0,
                refused: 0,
                refused_policies: vec![],
                deadline_missed: 0,
            });
            self.endpoints.len() - 1
        });
        &mut self.endpoints[index]
    }
}

struct Shared {
    id: SessionId,
    profile: Profile,
    topics: Option<Arc<TopicsView>>,
    sample: Option<String>,
    local: Option<SocketAddr>,
    created_millis: u64,
    config: ManagerConfig,
    commands: mpsc::Sender<Job>,
    /// Ends the worker's wait for the transport, so a command is not left until it times out.
    waker: Option<sf_core::Waker>,
    stop: AtomicBool,
    generated: AtomicU64,
    log: Mutex<Log>,
    recorded: Condvar,
    /// Carries the last sequence number to async subscribers.
    notify: watch::Sender<u64>,
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Shared {
    fn log(&self) -> MutexGuard<'_, Log> {
        // Each update finishes before its lock is released, so a poisoned log is still usable.
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker();
        }
    }

    fn record(&self, millis: u64, body: RecordBody) -> u64 {
        let mut log = self.log();
        match &body {
            RecordBody::Tx {
                req_id,
                count,
                data,
                ..
            } => {
                log.stats.tx = *count;
                log.stats.tx_bytes += data.bytes().len() as u64;
                log.in_flight.remove(req_id);
            }
            RecordBody::Rx { count, data, .. } => {
                log.stats.rx = *count;
                log.stats.rx_bytes += data.bytes().len() as u64;
            }
            RecordBody::Rejected { req_id, .. } => {
                log.stats.rejected += 1;
                log.in_flight.remove(req_id);
            }
            RecordBody::Status { status } => {
                log.stats.warnings += u64::from(matches!(status, Status::Warning(_)));
                match status {
                    Status::Connected { peer } => log.peers.push(peer.clone()),
                    Status::Disconnected { peer } => log.peers.retain(|known| known != peer),
                    Status::Peers { topic, side, count } => {
                        log.endpoint(topic, *side).matched = *count;
                    }
                    Status::QosMismatch {
                        topic,
                        side,
                        policies,
                        count,
                    } => {
                        let endpoint = log.endpoint(topic, *side);
                        endpoint.refused = *count;
                        endpoint.refused_policies.clone_from(policies);
                    }
                    Status::DeadlineMissed { topic, side, count } => {
                        log.endpoint(topic, *side).deadline_missed = *count;
                    }
                    Status::Matched { .. } | Status::Warning(_) => {}
                }
            }
            RecordBody::Closed { reason } => {
                log.closed = true;
                log.error.clone_from(reason);
                log.in_flight.clear();
                log.peers.clear();
                for endpoint in &mut log.endpoints {
                    endpoint.matched = 0;
                }
            }
        }
        log.last_seq += 1;
        let seq = log.last_seq;
        let record = Arc::new(Record { seq, millis, body });
        log.bytes += record.weight();
        log.records.push_back(record);
        while log.records.len() > 1
            && (log.records.len() > self.config.max_records || log.bytes > self.config.max_bytes)
        {
            if let Some(old) = log.records.pop_front() {
                log.bytes -= old.weight();
            }
        }
        drop(log);
        self.recorded.notify_all();
        self.notify.send_replace(seq);
        seq
    }

    fn execute(&self, session: &mut Session, job: Job) {
        let Job {
            req_id,
            request,
            reply,
        } = job;
        let to = request.to.clone().filter(|to| !to.trim().is_empty());
        let now = millis(SystemTime::now());
        let sent = request.packet().and_then(|packet| {
            let count = session.send_bytes_to(packet.data.bytes(), to.as_deref())?;
            Ok((count, packet))
        });
        let outcome = match sent {
            Ok((count, Packet { data, spans })) => {
                let size = data.bytes().len();
                let seq = self.record(
                    now,
                    RecordBody::Tx {
                        req_id: req_id.clone(),
                        count,
                        to: to.clone(),
                        binary: request.hex.is_some() || request.blocks.is_some(),
                        spans,
                        data,
                    },
                );
                Ok(Ack {
                    req_id,
                    seq,
                    count,
                    size,
                    to,
                })
            }
            Err(error) => {
                let reason = error.to_string();
                let seq = self.record(
                    now,
                    RecordBody::Rejected {
                        req_id,
                        reason: reason.clone(),
                    },
                );
                Err(SendError::Rejected { seq, reason })
            }
        };
        let _ = reply.send(outcome);
    }

    /// Runs until the session is stopped (`None`) or fails. Consumes the transport and the
    /// queue, so both are released before the session is reported as closed.
    fn drive(&self, mut session: Session, mut commands: mpsc::Receiver<Job>) -> Option<String> {
        // A transport that cannot be woken is checked often instead.
        let idle = if self.waker.is_some() {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(2)
        };
        while !self.stop.load(Ordering::Relaxed) {
            let mut wait = idle;
            for _ in 0..BATCH {
                let Ok(job) = commands.try_recv() else {
                    break;
                };
                self.execute(&mut session, job);
                wait = Duration::ZERO;
            }
            for _ in 0..BATCH {
                match session.poll(wait) {
                    Ok(Some(SessionEvent::Sample(sample))) => {
                        self.record(
                            sample.millis,
                            RecordBody::Rx {
                                count: sample.sequence,
                                source: sample.source,
                                dds: sample.dds,
                                data: sample.data,
                            },
                        );
                    }
                    Ok(Some(SessionEvent::Status(status))) => {
                        self.record(millis(SystemTime::now()), RecordBody::Status { status });
                    }
                    Ok(None) => break,
                    Err(error) => return Some(error.to_string()),
                }
                wait = Duration::ZERO;
            }
        }
        None
    }
}

/// Records the end of the session even if the worker panics.
struct Finish {
    shared: Arc<Shared>,
    reason: Option<String>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        let reason = self.reason.take();
        self.shared
            .record(millis(SystemTime::now()), RecordBody::Closed { reason });
    }
}

/// Cheap to clone. Remains readable after the session has ended.
#[derive(Clone)]
pub struct SessionHandle {
    shared: Arc<Shared>,
}

impl SessionHandle {
    fn start(
        id: SessionId,
        profile: Profile,
        session: Session,
        sample: Option<String>,
        config: ManagerConfig,
    ) -> Result<Self> {
        let (commands, queue) = mpsc::channel(COMMAND_QUEUE);
        let shared = Arc::new(Shared {
            id,
            profile,
            topics: session.topics(),
            sample,
            local: session.local_addr(),
            created_millis: millis(SystemTime::now()),
            config,
            commands,
            waker: session.waker(),
            stop: AtomicBool::new(false),
            generated: AtomicU64::new(0),
            log: Mutex::default(),
            recorded: Condvar::new(),
            notify: watch::Sender::new(0),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name(format!("sf-session-{}", shared.id))
            .spawn(move || {
                let mut finish = Finish {
                    shared: worker.clone(),
                    reason: Some("session worker panicked".into()),
                };
                finish.reason = worker.drive(session, queue);
            })?;
        Ok(Self { shared })
    }

    pub fn id(&self) -> &SessionId {
        &self.shared.id
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.shared.local
    }

    pub fn profile(&self) -> &Profile {
        &self.shared.profile
    }

    /// The topics and types of a DDS session by topic.
    pub fn topics(&self) -> Option<Arc<TopicsView>> {
        self.shared.topics.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.shared.log().closed
    }

    pub fn info(&self) -> SessionInfo {
        let log = self.shared.log();
        SessionInfo {
            id: self.shared.id.clone(),
            profile: self.shared.profile.clone(),
            local: self.shared.local,
            state: if log.closed {
                SessionState::Closed
            } else {
                SessionState::Active
            },
            error: log.error.clone(),
            created_millis: self.shared.created_millis,
            stats: log.stats,
            peers: log.peers.clone(),
            endpoints: log.endpoints.clone(),
            sample: self.shared.sample.clone(),
            first_seq: log.records.front().map_or(0, |r| r.seq),
            last_seq: log.last_seq,
        }
    }

    /// Queues a command, waiting while the queue is full. Dropping the future before it
    /// completes queues nothing.
    pub async fn submit(&self, request: SendRequest) -> std::result::Result<Ticket, SendError> {
        let slot = self.shared.commands.reserve().await;
        self.enqueue(slot.map_err(|_| SendError::Closed)?, request)
    }

    /// Queues a command or reports [`SendError::Busy`] at once.
    pub fn try_submit(&self, request: SendRequest) -> std::result::Result<Ticket, SendError> {
        let slot = self.shared.commands.try_reserve().map_err(|e| match e {
            mpsc::error::TrySendError::Full(()) => SendError::Busy,
            mpsc::error::TrySendError::Closed(()) => SendError::Closed,
        })?;
        self.enqueue(slot, request)
    }

    fn enqueue(
        &self,
        slot: mpsc::Permit<'_, Job>,
        mut request: SendRequest,
    ) -> std::result::Result<Ticket, SendError> {
        let req_id = {
            let mut log = self.shared.log();
            if log.closed {
                return Err(SendError::Closed);
            }
            let req_id = match request.req_id.take() {
                Some(id) if log.in_flight.contains(&id) => {
                    return Err(SendError::DuplicateRequest(id))
                }
                Some(id) => id,
                None => loop {
                    let n = self.shared.generated.fetch_add(1, Ordering::Relaxed) + 1;
                    let id = format!("auto-{n}");
                    if !log.in_flight.contains(&id) {
                        break id;
                    }
                },
            };
            log.in_flight.insert(req_id.clone());
            req_id
        };
        let (reply, outcome) = oneshot::channel();
        slot.send(Job {
            req_id: req_id.clone(),
            request,
            reply,
        });
        self.shared.wake();
        Ok(Ticket {
            req_id,
            outcome,
            known: None,
        })
    }

    /// Up to `limit` records after `after_seq` (0 = from the oldest), without waiting.
    pub fn read(&self, after_seq: u64, limit: usize) -> Page {
        Self::page(&self.shared.log(), after_seq, limit)
    }

    /// Like [`read`](Self::read), but waits up to `timeout` for the first record.
    pub fn wait(&self, after_seq: u64, limit: usize, timeout: Duration) -> Page {
        let (log, _) = self
            .shared
            .recorded
            .wait_timeout_while(self.shared.log(), timeout, |log| {
                log.last_seq <= after_seq && !log.closed
            })
            .unwrap_or_else(|e| e.into_inner());
        Self::page(&log, after_seq, limit)
    }

    fn page(log: &Log, after_seq: u64, limit: usize) -> Page {
        let first = log.records.front().map_or(1, |r| r.seq);
        // Sequence numbers are contiguous, so the offset is plain arithmetic.
        let skip = usize::try_from(after_seq.saturating_add(1).saturating_sub(first))
            .unwrap_or(usize::MAX);
        Page {
            records: log.records.iter().skip(skip).take(limit).cloned().collect(),
            missed: first.saturating_sub(after_seq.saturating_add(1)),
            closed: log.closed,
            last_seq: log.last_seq,
        }
    }

    /// The record as a message; `None` if it is not one or no longer kept.
    pub fn frame(&self, seq: u64) -> Option<Frame> {
        let page = self.read(seq.checked_sub(1)?, 1);
        let record = page.records.first().filter(|r| r.seq == seq)?;
        Frame::from_record(self.profile(), self.local_addr(), record)
    }

    /// Up to `limit` messages after `after_seq` that match `filter`. Large messages end the page
    /// early; `cursor` tells where to continue.
    pub fn frames(&self, after_seq: u64, limit: usize, filter: &Filter) -> FramePage {
        // Records are shared, so the log is only locked while they are listed.
        let page = self.read(after_seq, usize::MAX);
        let mut frames = Vec::new();
        let mut cursor = after_seq;
        let mut bytes = 0;
        for record in &page.records {
            if frames.len() >= limit || bytes >= FRAME_PAGE_BYTES {
                break;
            }
            cursor = record.seq;
            let frame = Frame::from_record(self.profile(), self.local_addr(), record)
                .filter(|frame| filter.matches(frame));
            bytes += frame.as_ref().map_or(0, |f| f.data.bytes().len());
            frames.extend(frame);
        }
        FramePage {
            frames,
            cursor,
            missed: page.missed,
            closed: page.closed,
            last_seq: page.last_seq,
        }
    }

    /// Follows the log from `after_seq`. Subscribers are independent of each other.
    pub fn subscribe(&self, after_seq: u64) -> Subscription {
        Subscription {
            session: self.clone(),
            cursor: after_seq,
            changed: self.shared.notify.subscribe(),
        }
    }

    fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake();
    }

    fn wait_closed(&self, timeout: Duration) -> bool {
        let (log, _) = self
            .shared
            .recorded
            .wait_timeout_while(self.shared.log(), timeout, |log| !log.closed)
            .unwrap_or_else(|e| e.into_inner());
        log.closed
    }
}

pub struct Subscription {
    session: SessionHandle,
    cursor: u64,
    changed: watch::Receiver<u64>,
}

impl Subscription {
    /// Pass this to [`SessionHandle::subscribe`] to resume after a reconnect.
    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    /// The next records, or `None` once the session has ended and everything was read.
    /// Cancel safe.
    pub async fn next(&mut self) -> Option<Page> {
        loop {
            self.changed.borrow_and_update();
            let page = self.session.read(self.cursor, PAGE);
            if let Some(last) = page.records.last() {
                self.cursor = last.seq;
                return Some(page);
            }
            if page.closed || self.changed.changed().await.is_err() {
                return None;
            }
        }
    }
}

/// Owns every session of the server.
pub struct SessionManager {
    config: ManagerConfig,
    prefix: String,
    created: AtomicU64,
    /// In creation order.
    sessions: Mutex<Vec<SessionHandle>>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new(ManagerConfig::default())
    }
}

impl SessionManager {
    pub fn new(config: ManagerConfig) -> Self {
        Self {
            config,
            prefix: format!("s{:x}", millis(SystemTime::now())),
            created: AtomicU64::new(0),
            sessions: Mutex::default(),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, Vec<SessionHandle>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the transport and starts the session. Blocks while connecting.
    pub fn open(&self, profile: Profile) -> Result<SessionHandle> {
        self.open_for(profile, None)
    }

    /// Like [`open`](Self::open), on behalf of a sample.
    pub(crate) fn open_for(
        &self,
        mut profile: Profile,
        sample: Option<String>,
    ) -> Result<SessionHandle> {
        self.make_room(&mut self.sessions())?;
        let session = profile.clone().open()?;
        // Read by now, and not worth keeping for as long as the session is listed.
        match &mut profile {
            Profile::Dds { xml_content, .. } => *xml_content = None,
            Profile::DdsTopics(topics) => {
                topics.documents.iter_mut().for_each(|d| d.content = None);
                topics.domain = session.topics().map(|view| view.domain);
            }
            _ => {}
        }
        // Connecting may take seconds, so the list is not locked meanwhile and is checked again.
        let mut sessions = self.sessions();
        self.make_room(&mut sessions)?;
        let n = self.created.fetch_add(1, Ordering::Relaxed) + 1;
        let id = SessionId(format!("{}-{n}", self.prefix));
        let handle = SessionHandle::start(id, profile, session, sample, self.config)?;
        sessions.push(handle.clone());
        Ok(handle)
    }

    fn make_room(&self, sessions: &mut Vec<SessionHandle>) -> Result<()> {
        while sessions.len() >= self.config.max_sessions {
            let Some(ended) = sessions.iter().position(SessionHandle::is_closed) else {
                return Err(Error::Config(format!(
                    "session limit of {} reached",
                    self.config.max_sessions
                )));
            };
            sessions.remove(ended);
        }
        Ok(())
    }

    /// No session can be opened until one ends.
    pub fn is_full(&self) -> bool {
        let sessions = self.sessions();
        sessions.iter().filter(|s| !s.is_closed()).count() >= self.config.max_sessions
    }

    pub fn get(&self, id: &str) -> Option<SessionHandle> {
        self.sessions()
            .iter()
            .find(|s| s.id().as_str() == id)
            .cloned()
    }

    /// Sessions in creation order. One that ended on its own stays listed, with its log, until
    /// it is closed.
    pub fn list(&self) -> Vec<SessionInfo> {
        self.sessions().iter().map(SessionHandle::info).collect()
    }

    /// Stops a session and waits until its transport is released, but keeps its log readable.
    /// `Ok(None)` means there is no such session. If the transport does not let go in time this
    /// can be retried. Blocks.
    pub fn stop(&self, id: &str) -> Result<Option<SessionInfo>> {
        let Some(session) = self.get(id) else {
            return Ok(None);
        };
        session.stop();
        if !session.wait_closed(CLOSE_TIMEOUT) {
            return Err(Error::Backend(format!(
                "session {id} is still releasing its transport"
            )));
        }
        Ok(Some(session.info()))
    }

    /// Like [`stop`](Self::stop), then forgets the session.
    pub fn close(&self, id: &str) -> Result<Option<SessionInfo>> {
        let info = self.stop(id)?;
        self.sessions().retain(|s| s.id().as_str() != id);
        Ok(info)
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        for session in self.sessions().iter() {
            session.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_carry_exactly_one_payload() {
        let bytes = |json: &str| {
            let request = serde_json::from_str::<SendRequest>(json).unwrap();
            request.packet().map(|p| p.data.bytes().to_vec())
        };
        assert_eq!(bytes(r#"{"text":"안"}"#).unwrap(), "안".as_bytes());
        assert_eq!(bytes(r#"{"hex":"00 ff"}"#).unwrap(), [0, 255]);
        assert_eq!(
            bytes(r#"{"hex":"01 02","checksum":"sum8"}"#).unwrap(),
            [1, 2, 3]
        );
        assert_eq!(
            bytes(r#"{"blocks":[{"kind":"ctrl","ctrl":"STX"},{"kind":"str","val":"A"}],"checksum":"xor"}"#)
                .unwrap(),
            [2, 0x41, 0x43]
        );
        assert!(bytes(r#"{"hex":"0"}"#).is_err());
        assert!(bytes(r#"{"text":"a","hex":"00"}"#).is_err());
        assert!(bytes(r#"{"text":"a","blocks":[]}"#).is_err());
        assert!(bytes("{}").is_err());
    }

    #[test]
    fn records_serialize_flat() {
        let record = Record {
            seq: 3,
            millis: 9,
            body: RecordBody::Tx {
                req_id: "a".into(),
                count: 1,
                to: None,
                binary: false,
                spans: vec![],
                data: Data::from(b"Hi".to_vec()),
            },
        };
        assert_eq!(
            serde_json::to_value(record).unwrap(),
            serde_json::json!({"seq":3,"millis":9,"type":"tx","req_id":"a","count":1,"to":null,
                "size":2,"text":"Hi","hex":"48 69"})
        );
    }
}
