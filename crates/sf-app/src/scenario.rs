//! Runs and records scenarios on a managed session, without a UI.
//!
//! * `send` passes only once the session confirmed that very command.
//! * `expect` reads the session log from the first `send` after the previous `expect`, so an
//!   answer that arrived during a `delay` counts and one from before the `send` does not.
//!   Matching consumes the log up to the match: later steps only see later messages.
//! * `loop` repeats the `steps` steps right above it (0: everything above) until they have run
//!   `count` times in total.
//! * `send` with `repeat` sends the same message that many times, `interval_ms` apart.
//! * The first failure ends the run; the remaining steps are skipped.

use crate::{
    filter::hex_contains,
    manager::{RecordBody, SendError, SendRequest, SessionHandle},
    packet::Checksum,
    parse_hex, Data,
};
use serde::{Deserialize, Serialize};
use sf_core::Result;
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How often a waiting step looks at stop, pause and the session.
const TICK: Duration = Duration::from_millis(50);
/// A command the transport neither sent nor refused by then has failed.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_EXPECT_MS: u64 = 1500;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendMode {
    #[default]
    Text,
    /// Checked and sent without insignificant whitespace.
    Json,
    Hex,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    /// Case-insensitive substring.
    #[default]
    Text,
    /// Byte sequence.
    Hex,
}

fn default_expect_ms() -> u64 {
    DEFAULT_EXPECT_MS
}

/// The JSON is what the UI exports, plus `checksum`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Step {
    Send {
        #[serde(default)]
        mode: SendMode,
        payload: String,
        /// Destination override; empty means the target of the session.
        #[serde(default)]
        to: String,
        /// Appended to `payload` when sending. `payload` itself never includes it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checksum: Option<Checksum>,
        /// How many times this very message is sent; 0 and 1 both mean once.
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        repeat: u32,
        /// Pause between the repeated sends in milliseconds.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        interval_ms: u64,
    },
    Delay {
        ms: u64,
    },
    Expect {
        #[serde(default, rename = "match")]
        mode: MatchMode,
        /// Empty matches any message.
        #[serde(default)]
        pattern: String,
        /// Milliseconds from the start of this step.
        #[serde(default = "default_expect_ms")]
        timeout: u64,
        /// Only messages whose source (peer address) contain this are considered; empty means any.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        from: String,
        /// DDS: only samples of this topic count; empty means any.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        topic: String,
    },
    Loop {
        count: u32,
        /// How many of the steps right above are repeated; 0 means all of them.
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        steps: u32,
        /// Pause before starting the next iteration in milliseconds.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        interval_ms: u64,
    },
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    /// `tcp`, `udp` or `dds`; absent for scenarios saved before the tag existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    #[default]
    Pending,
    Running,
    Passed,
    Failed,
    /// Not reached because the run ended earlier.
    Skipped,
}

/// Outcome of the latest execution of a step.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct StepResult {
    pub index: usize,
    pub status: StepStatus,
    /// How often the step was started; more than 1 inside a loop.
    pub runs: u32,
    pub elapsed_ms: u64,
    /// Log position of the sent message, or of the message that satisfied an `expect`.
    pub matched_seq: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Paused,
    Passed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub name: String,
    /// Protocol tag of the scenario, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proto: Option<String>,
    pub session: String,
    pub status: RunStatus,
    pub started_millis: u64,
    pub elapsed_ms: u64,
    pub passed: usize,
    pub failed: usize,
    pub steps: Vec<StepResult>,
}

impl RunReport {
    pub fn finished(&self) -> bool {
        !matches!(self.status, RunStatus::Running | RunStatus::Paused)
    }
}

struct Progress {
    stop: bool,
    paused: Option<Instant>,
    paused_time: Duration,
    outcome: Option<RunStatus>,
    elapsed: Option<Duration>,
    steps: Vec<StepResult>,
}

struct Shared {
    name: String,
    proto: Option<String>,
    session: SessionHandle,
    started: Instant,
    started_millis: u64,
    progress: Mutex<Progress>,
    changed: Condvar,
}

/// A running or finished scenario. Cheap to clone; it runs on even if every handle is dropped.
#[derive(Clone)]
pub struct ScenarioRun {
    shared: Arc<Shared>,
}

impl ScenarioRun {
    pub fn start(session: SessionHandle, scenario: Scenario) -> Result<Self> {
        let steps = (0..scenario.steps.len())
            .map(|index| StepResult {
                index,
                ..StepResult::default()
            })
            .collect();
        let shared = Arc::new(Shared {
            name: scenario.name,
            proto: scenario.proto,
            session,
            started: Instant::now(),
            started_millis: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            progress: Mutex::new(Progress {
                stop: false,
                paused: None,
                paused_time: Duration::ZERO,
                outcome: None,
                elapsed: None,
                steps,
            }),
            changed: Condvar::new(),
        });
        // Taken here, so whatever arrives after `start` returns can satisfy the first `expect`.
        let cursor = shared.session.info().last_seq;
        let worker = Worker {
            shared: shared.clone(),
            steps: scenario.steps,
            cursor,
            sent_since_expect: false,
        };
        std::thread::Builder::new()
            .name("sf-scenario".into())
            .spawn(move || worker.run())?;
        Ok(Self { shared })
    }

    pub fn report(&self) -> RunReport {
        self.shared.report(&self.shared.progress())
    }

    /// Ends the run at the step in progress, which counts as skipped.
    pub fn stop(&self) {
        self.shared.progress().stop = true;
        self.shared.changed.notify_all();
    }

    /// Freeze delay and receive deadlines. Incoming messages stay in the log.
    pub fn pause(&self) {
        self.shared
            .progress()
            .paused
            .get_or_insert_with(Instant::now);
        self.shared.changed.notify_all();
    }

    pub fn resume(&self) {
        let mut progress = self.shared.progress();
        if let Some(start) = progress.paused.take() {
            progress.paused_time += start.elapsed();
        }
        self.shared.changed.notify_all();
    }

    /// Waits up to `timeout` for the end and reports where the run is.
    pub fn wait(&self, timeout: Duration) -> RunReport {
        let (progress, _) = self
            .shared
            .changed
            .wait_timeout_while(self.shared.progress(), timeout, |p| p.outcome.is_none())
            .unwrap_or_else(|e| e.into_inner());
        self.shared.report(&progress)
    }
}

impl Shared {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn report(&self, progress: &Progress) -> RunReport {
        let count = |status| progress.steps.iter().filter(|s| s.status == status).count();
        RunReport {
            name: self.name.clone(),
            proto: self.proto.clone(),
            session: self.session.id().to_string(),
            status: progress.outcome.unwrap_or(if progress.paused.is_some() {
                RunStatus::Paused
            } else {
                RunStatus::Running
            }),
            started_millis: self.started_millis,
            elapsed_ms: progress
                .elapsed
                .unwrap_or_else(|| self.started.elapsed())
                .as_millis() as u64,
            passed: count(StepStatus::Passed),
            failed: count(StepStatus::Failed),
            steps: progress.steps.clone(),
        }
    }

    fn finish(&self, outcome: RunStatus) {
        let mut progress = self.progress();
        if progress.outcome.is_some() {
            return;
        }
        for step in &mut progress.steps {
            if matches!(step.status, StepStatus::Pending | StepStatus::Running) {
                step.status = StepStatus::Skipped;
            }
        }
        progress.outcome = Some(outcome);
        progress.elapsed = Some(self.started.elapsed());
        drop(progress);
        self.changed.notify_all();
    }
}

/// Why a step did not pass.
enum Halt {
    Stopped,
    Failed(String),
}

type StepOutcome = std::result::Result<Option<u64>, Halt>;

fn failed<T>(message: impl Into<String>) -> std::result::Result<T, Halt> {
    Err(Halt::Failed(message.into()))
}

struct Worker {
    shared: Arc<Shared>,
    steps: Vec<Step>,
    /// Log position up to which messages are of no interest to the next `expect`.
    cursor: u64,
    sent_since_expect: bool,
}

/// Ends the run even if the worker panics.
struct Finish(Arc<Shared>);

impl Drop for Finish {
    fn drop(&mut self) {
        self.0.finish(RunStatus::Failed);
    }
}

impl Worker {
    fn run(mut self) {
        let finish = Finish(self.shared.clone());
        let outcome = self.run_steps();
        finish.0.finish(outcome);
    }

    fn run_steps(&mut self) -> RunStatus {
        let mut repeats: Vec<Option<u32>> = vec![None; self.steps.len()];
        let mut index = 0;
        while index < self.steps.len() {
            let ready = self.hold(Duration::ZERO);
            let started = Instant::now();
            self.update(index, |step| {
                step.status = StepStatus::Running;
                step.runs += 1;
                step.elapsed_ms = 0;
                step.matched_seq = None;
                step.error = None;
            });
            let step = self.steps[index].clone();
            let mut next = index + 1;
            let outcome = ready.and_then(|()| match &step {
                Step::Send {
                    mode,
                    payload,
                    to,
                    checksum,
                    repeat,
                    interval_ms,
                } => self.send_repeated(*mode, payload, to, *checksum, *repeat, *interval_ms),
                Step::Delay { ms } => self.hold(Duration::from_millis(*ms)).map(|()| None),
                Step::Expect {
                    mode,
                    pattern,
                    timeout,
                    from,
                    topic,
                } => self.expect(*mode, pattern, from, topic, Duration::from_millis(*timeout)),
                Step::Loop {
                    count,
                    steps,
                    interval_ms,
                } => {
                    let left = repeats[index].get_or_insert(count.saturating_sub(1));
                    if *left > 0 {
                        *left -= 1;
                        if *interval_ms > 0 {
                            self.hold(Duration::from_millis(*interval_ms))?;
                        }
                        let span = if *steps == 0 {
                            index
                        } else {
                            (*steps as usize).min(index)
                        };
                        next = index - span;
                        // The inner loops start over with the next pass.
                        if *steps != 0 {
                            for inner in &mut repeats[next..index] {
                                *inner = None;
                            }
                        }
                    }
                    Ok(None)
                }
            });
            let elapsed_ms = started.elapsed().as_millis() as u64;
            match outcome {
                Ok(matched_seq) => self.update(index, |step| {
                    step.status = StepStatus::Passed;
                    step.elapsed_ms = elapsed_ms;
                    step.matched_seq = matched_seq;
                }),
                Err(Halt::Stopped) => return RunStatus::Stopped,
                Err(Halt::Failed(error)) => {
                    self.update(index, |step| {
                        step.status = StepStatus::Failed;
                        step.elapsed_ms = elapsed_ms;
                        step.error = Some(error);
                    });
                    return RunStatus::Failed;
                }
            }
            index = next;
        }
        RunStatus::Passed
    }

    fn update(&self, index: usize, change: impl FnOnce(&mut StepResult)) {
        change(&mut self.shared.progress().steps[index]);
        self.shared.changed.notify_all();
    }

    fn stopped(&self) -> bool {
        self.shared.progress().stop
    }

    /// Lets `duration` pass, not counting pauses. With zero it only waits out a pause.
    fn hold(&self, duration: Duration) -> std::result::Result<(), Halt> {
        let mut left = duration;
        let mut progress = self.shared.progress();
        loop {
            if progress.stop {
                return Err(Halt::Stopped);
            }
            if left.is_zero() && progress.paused.is_none() {
                return Ok(());
            }
            let running = progress.paused.is_none();
            let since = Instant::now();
            let nap = if running { left.min(TICK) } else { TICK };
            progress = self
                .shared
                .changed
                .wait_timeout(progress, nap)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if running {
                left = left.saturating_sub(since.elapsed());
            }
            if (!left.is_zero() || progress.paused.is_some()) && self.shared.session.is_closed() {
                return failed("session is closed");
            }
        }
    }

    fn send_repeated(
        &mut self,
        mode: SendMode,
        payload: &str,
        to: &str,
        checksum: Option<Checksum>,
        repeat: u32,
        interval_ms: u64,
    ) -> StepOutcome {
        let mut last = None;
        for round in 0..repeat.max(1) {
            if round > 0 {
                self.hold(Duration::from_millis(interval_ms))?;
            }
            last = self.send(mode, payload, to, checksum)?;
        }
        Ok(last)
    }

    fn send(
        &mut self,
        mode: SendMode,
        payload: &str,
        to: &str,
        checksum: Option<Checksum>,
    ) -> StepOutcome {
        let mut request = SendRequest {
            to: Some(to.to_owned()),
            checksum,
            ..SendRequest::default()
        };
        match mode {
            SendMode::Text => request.text = Some(payload.to_owned()),
            SendMode::Hex => request.hex = Some(payload.to_owned()),
            SendMode::Json => match compact_json(payload) {
                Ok(json) => request.text = Some(json),
                Err(error) => return failed(format!("invalid JSON: {error}")),
            },
        }
        let session = self.shared.session.clone();
        let deadline = Instant::now() + SEND_TIMEOUT;
        let mut seen = session.info().last_seq;
        let mut ticket = loop {
            match session.try_submit(request.clone()) {
                Ok(ticket) => break ticket,
                Err(SendError::Busy) if Instant::now() < deadline => {
                    if self.stopped() {
                        return Err(Halt::Stopped);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return failed(error.to_string()),
            }
        };
        let seq = loop {
            // Watching the log keeps `stop` responsive; the ticket covers an evicted record.
            let page = session.wait(seen, usize::MAX, TICK);
            let own = page.records.iter().find_map(|record| match &record.body {
                RecordBody::Tx { req_id, .. } if req_id == ticket.req_id() => Some(Ok(record.seq)),
                RecordBody::Rejected { req_id, reason } if req_id == ticket.req_id() => {
                    Some(failed(reason.clone()))
                }
                _ => None,
            });
            if let Some(outcome) = own {
                break outcome?;
            }
            match ticket.peek() {
                Some(Ok(ack)) => break ack.seq,
                Some(Err(error)) => return failed(error.to_string()),
                None => {}
            }
            if self.stopped() {
                return Err(Halt::Stopped);
            }
            if Instant::now() >= deadline {
                return failed("the session did not confirm the command");
            }
            seen = page.last_seq;
        };
        if !self.sent_since_expect {
            self.cursor = self.cursor.max(seq);
            self.sent_since_expect = true;
        }
        Ok(Some(seq))
    }

    fn expect(
        &mut self,
        mode: MatchMode,
        pattern: &str,
        from: &str,
        topic: &str,
        timeout: Duration,
    ) -> StepOutcome {
        if mode == MatchMode::Hex && !pattern.trim().is_empty() && parse_hex(pattern).is_err() {
            return failed(format!("invalid hex pattern '{pattern}'"));
        }
        let text = pattern.to_lowercase();
        let matches = |data: &Data| match mode {
            _ if pattern.trim().is_empty() => true,
            MatchMode::Text => data.text().to_lowercase().contains(&text),
            MatchMode::Hex => hex_contains(data.bytes(), pattern),
        };
        let active_time = || {
            let progress = self.shared.progress();
            progress
                .paused
                .unwrap_or_else(Instant::now)
                .duration_since(self.shared.started)
                .saturating_sub(progress.paused_time)
        };
        let start = active_time();
        let mut missed = 0;
        // What the log holds at the deadline still counts, but nothing newer: otherwise a
        // steady stream of other messages would keep this step alive forever.
        let mut end = u64::MAX;
        loop {
            self.hold(Duration::ZERO)?;
            let left = timeout.saturating_sub(active_time().saturating_sub(start));
            let page = self.shared.session.wait(self.cursor, 256, left.min(TICK));
            self.hold(Duration::ZERO)?;
            missed += page.missed;
            if left.is_zero() && end == u64::MAX {
                end = page.last_seq;
            }
            for record in page.records.iter().take_while(|r| r.seq <= end) {
                self.cursor = record.seq;
                if let RecordBody::Rx {
                    data, source, dds, ..
                } = &record.body
                {
                    let from_ok = from.is_empty() || source.contains(from);
                    let topic_ok =
                        topic.is_empty() || dds.as_ref().is_some_and(|d| d.info.topic == topic);
                    if from_ok && topic_ok && matches(data) {
                        self.sent_since_expect = false;
                        return Ok(Some(record.seq));
                    }
                }
            }
            if self.stopped() {
                return Err(Halt::Stopped);
            }
            if !page.records.is_empty() && self.cursor < end {
                continue;
            }
            let error = if page.closed {
                "session is closed"
            } else if left.is_zero() {
                "timed out"
            } else {
                continue;
            };
            return failed(if missed > 0 {
                format!("{error}; {missed} earlier events were no longer available")
            } else {
                error.to_owned()
            });
        }
    }
}

/// Removes whitespace between tokens and keeps everything else, including key order.
pub(crate) fn compact_json(text: &str) -> serde_json::Result<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text)?;
    let (mut quoted, mut escaped) = (false, false);
    Ok(text
        .chars()
        .filter(|&c| {
            let keep = quoted || !c.is_ascii_whitespace();
            if quoted {
                quoted = c != '"' || escaped;
                escaped = c == '\\' && !escaped;
            } else {
                quoted = c == '"';
            }
            keep
        })
        .collect())
}

/// Gaps up to this length are reaction time, not part of the scenario.
const IGNORED_GAP_MS: u64 = 400;
const MAX_DELAY_MS: u64 = 5000;
const MAX_EXPECT_MS: u64 = 60_000;
const PATTERN_LIMIT: usize = 64;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Recording {
    pub steps: Vec<Step>,
    /// Events evicted from the session log before they were converted.
    pub missed: u64,
}

/// Turns what happens in a session, by whichever client, into steps.
///
/// It only marks a position in the session log, so recording costs nothing while it runs.
#[derive(Clone)]
pub struct Recorder {
    session: SessionHandle,
    from: u64,
    before: Recording,
}

impl Recorder {
    pub fn start(session: SessionHandle) -> Self {
        Self::resume(session, Recording::default())
    }

    /// Continues an earlier recording. What happened in between is not part of it.
    pub fn resume(session: SessionHandle, before: Recording) -> Self {
        let from = session.info().last_seq;
        Self {
            session,
            from,
            before,
        }
    }

    /// The steps up to now. Can be called repeatedly; the last call ends the recording.
    pub fn recording(&self) -> Recording {
        let page = self.session.read(self.from, usize::MAX);
        let destination = match self.session.info().profile {
            crate::Profile::Udp { target, .. } => target.to_string(),
            _ => String::new(),
        };
        let mut steps = self.before.steps.clone();
        let mut previous: Option<u64> = None;
        for record in &page.records {
            let gap = previous.map_or(0, |at| record.millis.saturating_sub(at));
            match &record.body {
                RecordBody::Tx {
                    to, data, binary, ..
                } => {
                    if gap > IGNORED_GAP_MS {
                        steps.push(Step::Delay {
                            ms: gap.min(MAX_DELAY_MS),
                        });
                    }
                    // The bytes as sent, so an attached checksum is part of the payload and
                    // must not be attached again.
                    let (mode, payload) = match printable(data) {
                        Some(text) if !binary => (SendMode::Text, text.to_owned()),
                        _ => (SendMode::Hex, data.hex()),
                    };
                    steps.push(Step::Send {
                        mode,
                        payload,
                        to: to.clone().unwrap_or_else(|| destination.clone()),
                        checksum: None,
                        repeat: 0,
                        interval_ms: 0,
                    });
                }
                RecordBody::Rx { data, .. } => {
                    let (mode, pattern) = match printable(data) {
                        Some(text) => (MatchMode::Text, text.chars().take(PATTERN_LIMIT).collect()),
                        None => {
                            let bytes = data.bytes();
                            let head = &bytes[..bytes.len().min(PATTERN_LIMIT)];
                            (MatchMode::Hex, crate::to_hex(head))
                        }
                    };
                    steps.push(Step::Expect {
                        mode,
                        pattern,
                        // An answer that was slow while recording may be slow again.
                        timeout: (gap * 2).clamp(DEFAULT_EXPECT_MS, MAX_EXPECT_MS),
                        from: String::new(),
                        topic: String::new(),
                    });
                }
                RecordBody::Rejected { .. }
                | RecordBody::Status { .. }
                | RecordBody::Closed { .. } => continue,
            }
            previous = Some(record.millis);
        }
        Recording {
            steps,
            missed: self.before.missed + page.missed,
        }
    }
}

fn printable(data: &Data) -> Option<&str> {
    std::str::from_utf8(data.bytes()).ok().filter(|text| {
        !text
            .chars()
            .any(|c| c.is_control() && !"\r\n\t".contains(c))
    })
}
