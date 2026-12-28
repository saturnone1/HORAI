//! `/api/v1`: everything HORAI can do, for the browser UI, scripts and AI agents alike.
//!
//! Clients share sessions: what one sends or receives, all of them see.

use crate::error::{ApiError, ApiResult, Body, Params, Raw, Route};
use axum::{
    body::Body as Reply,
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures_util::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sf_app::{
    dds_schema::{self, CatalogInfo, SchemaInfo},
    dissect::{dissect, Dissection},
    env_profile::{
        DdsDiscoveryMode, EnvironmentProfile, EnvironmentState, EnvironmentStore,
        EnvironmentSummary, PatchError,
    },
    export::{csv_row, CSV_HEADER},
    filter::Filter,
    firewall::{self, Firewall},
    frame::Frame,
    manager::{
        Ack, FramePage, Page, Record, RecordBody, SendRequest, SessionHandle, SessionInfo,
        SessionManager, SessionState, Stats,
    },
    packet::{self, Checksum, NetInterface, Packet},
    samples::{sample_steps, RunningSample, SampleInfo, Samples, SAMPLES},
    scenario::{Recorder, Recording, RunReport, RunStatus, Scenario, ScenarioRun, Step},
    store::ScenarioStore,
    DocumentRef, Profile, TopicsView,
};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Largest request. A 1 MiB TCP message needs 3 MiB as `"48 65 .."`.
pub const MAX_BODY: usize = 4 << 20;
const DEFAULT_FRAMES: usize = 100;
const MAX_FRAMES: usize = 1000;
/// A command without an outcome by then is reported; it may still be sent.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RUN_WAIT: Duration = Duration::from_secs(30);
/// Runs kept, finished ones first to go.
const MAX_RUNS: usize = 100;
/// What a client may rely on, for those that have to work with several versions.
const CAPABILITIES: [&str; 28] = [
    "tcp.client",
    "tcp.server",
    "udp.unicast",
    "udp.broadcast",
    "udp.multicast",
    "dds.xml_file",
    "dds.xml_content",
    "dds.qos_override",
    "dds.documents",
    "dds.topics",
    "frames.filter",
    "frames.dissection",
    "events.sse",
    "export.csv",
    "export.json",
    "scenarios.run",
    "recording.append",
    "samples.run",
    "samples.steps",
    "firewall.check",
    "environment.profile",
    "environment.patch",
    "environment.reset",
    "dds.network",
    "dds.topic_qos",
    "dds.schema_writer",
    "scenarios.proto",
    "auth.login",
];
/// Raised when something a client relies on changes in an incompatible way.
const API_VERSION: u32 = 1;

/// The state behind the API. Cheap to clone.
#[derive(Clone)]
pub struct Api(Arc<Inner>);

struct Inner {
    manager: SessionManager,
    scenarios: ScenarioStore,
    environment: EnvironmentStore,
    samples: Samples,
    /// By session. Every client of a session shares its recording.
    recorders: Mutex<HashMap<String, Recorder>>,
    /// The last finished recording by session, to be continued on request.
    recorded: Mutex<HashMap<String, Recording>>,
    started_millis: u64,
    runs: Mutex<VecDeque<(String, Run)>>,
    run_prefix: String,
    started_runs: AtomicU64,
}

enum Run {
    Live(ScenarioRun),
    /// Only the report, so the log of the session can be freed.
    Done(RunReport),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs work that blocks or takes long outside the async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))
}

impl Api {
    /// Keeps scenarios in the given file, or in memory without one.
    pub fn new(scenarios: Option<PathBuf>) -> Self {
        Self::with_paths(scenarios, None)
    }

    /// Keeps scenarios and the environment profile in the given files, or in memory without them.
    pub fn with_paths(scenarios: Option<PathBuf>, environment: Option<PathBuf>) -> Self {
        Self::with_manager_and_env(scenarios, environment, SessionManager::default())
    }

    pub fn with_manager(scenarios: Option<PathBuf>, manager: SessionManager) -> Self {
        Self::with_manager_and_env(scenarios, None, manager)
    }

    fn with_manager_and_env(
        scenarios: Option<PathBuf>,
        environment: Option<PathBuf>,
        manager: SessionManager,
    ) -> Self {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Self(Arc::new(Inner {
            manager,
            scenarios: ScenarioStore::new(scenarios),
            environment: EnvironmentStore::new(environment),
            samples: Samples::default(),
            recorders: Mutex::default(),
            recorded: Mutex::default(),
            started_millis: started,
            runs: Mutex::default(),
            run_prefix: format!("r{started:x}"),
            started_runs: AtomicU64::new(0),
        }))
    }

    /// Compact summary of the active environment & connection mode, for `/healthz` and `/status`.
    pub fn environment_summary(&self) -> Option<EnvironmentSummary> {
        self.0
            .environment
            .load()
            .ok()
            .map(|state| state.profile.summary(state.configured))
    }

    fn session(&self, id: &str) -> ApiResult<SessionHandle> {
        self.0
            .manager
            .get(id)
            .ok_or_else(|| ApiError::not_found("session", id))
    }

    /// Frees what refers to finished runs and forgotten sessions.
    fn tidy(&self) {
        for (_, run) in lock(&self.0.runs).iter_mut() {
            if let Run::Live(live) = run {
                let report = live.report();
                if report.finished() {
                    *run = Run::Done(report);
                }
            }
        }
        lock(&self.0.recorders).retain(|id, _| self.0.manager.get(id).is_some());
        lock(&self.0.recorded).retain(|id, _| self.0.manager.get(id).is_some());
    }

    fn start_run(&self, session: SessionHandle, scenario: Scenario) -> ApiResult<RunView> {
        self.tidy();
        let mut runs = lock(&self.0.runs);
        if runs.len() >= MAX_RUNS {
            let Some(oldest) = runs.iter().position(|(_, run)| matches!(run, Run::Done(_))) else {
                let message = format!("{MAX_RUNS} scenarios are already running");
                return Err(ApiError::conflict("run_limit", message).retryable());
            };
            runs.remove(oldest);
        }
        let run = ScenarioRun::start(session, scenario)?;
        let n = self.0.started_runs.fetch_add(1, Ordering::Relaxed) + 1;
        let view = RunView {
            run_id: format!("{}-{n}", self.0.run_prefix),
            report: run.report(),
        };
        runs.push_back((view.run_id.clone(), Run::Live(run)));
        Ok(view)
    }

    /// Applies `act` to a run that has not finished and reports where it is.
    fn with_run(&self, id: &str, act: impl FnOnce(&ScenarioRun)) -> ApiResult<RunView> {
        let runs = lock(&self.0.runs);
        let (_, run) = runs
            .iter()
            .find(|(known, _)| known == id)
            .ok_or_else(|| ApiError::not_found("run", id))?;
        let report = match run {
            Run::Live(run) => {
                act(run);
                run.report()
            }
            Run::Done(report) => report.clone(),
        };
        Ok(RunView {
            run_id: id.to_owned(),
            report,
        })
    }
}

pub fn router(api: Api) -> Router {
    Router::new()
        .route("/status", get(status))
        .route(
            "/environment",
            get(get_environment)
                .put(save_environment)
                .post(save_environment)
                .patch(patch_environment),
        )
        .route("/environment/reset", post(reset_environment))
        .route("/interfaces", get(interfaces))
        .route("/firewall", get(firewall))
        .route("/samples", get(list_samples))
        .route("/samples/{id}/start", post(start_sample))
        .route("/samples/{id}/stop", post(stop_sample))
        .route("/sessions", get(list_sessions).post(open_session))
        .route("/sessions/{id}", get(get_session).delete(close_session))
        .route("/sessions/{id}/send", post(send))
        .route("/sessions/{id}/topics", get(session_topics))
        .route("/sessions/{id}/frames", get(frames))
        .route("/sessions/{id}/frames/{seq}/dissection", get(dissection))
        .route("/sessions/{id}/events", get(events))
        .route("/sessions/{id}/stats", get(stats))
        .route("/sessions/{id}/export", get(export))
        .route("/sessions/{id}/record", get(record_state))
        .route("/sessions/{id}/record/start", post(record_start))
        .route("/sessions/{id}/record/stop", post(record_stop))
        .route("/sessions/{id}/scenarios/run", post(run_scenario))
        .route("/runs", get(list_runs))
        .route("/runs/{id}", get(get_run))
        .route("/runs/{id}/{action}", post(control_run))
        .route("/filters/check", get(check_filter))
        .route("/packets/build", post(build_packet))
        .route("/packets/checksum", post(checksums))
        .route("/dds/schema", get(read_schema).post(parse_schema))
        .route("/dds/documents", post(read_documents))
        .route("/scenarios", get(list_scenarios).post(save_scenario))
        .route(
            "/scenarios/{name}",
            get(get_scenario).delete(delete_scenario),
        )
        .fallback(|uri: Uri| async move { ApiError::not_found("endpoint", uri.path()) })
        .method_not_allowed_fallback(|| async {
            ApiError::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "this endpoint does not support the method",
            )
        })
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(api)
}

// ---- sessions ---------------------------------------------------------------------------------

async fn interfaces() -> ApiResult<Json<Vec<NetInterface>>> {
    blocking(packet::list_interfaces).await.map(Json)
}

/// Whether this computer lets the server receive from others.
async fn firewall() -> ApiResult<Json<Firewall>> {
    blocking(firewall::look).await.map(Json)
}

#[derive(Serialize)]
struct Sessions {
    sessions: Vec<SessionInfo>,
}

async fn list_sessions(State(api): State<Api>) -> Json<Sessions> {
    Json(Sessions {
        sessions: api.0.manager.list(),
    })
}

async fn open_session(
    State(api): State<Api>,
    Body(request): Body<Value>,
) -> ApiResult<(StatusCode, Json<SessionInfo>)> {
    // Written out because `Profile::deserialize` is the helper for only a part of the forms.
    let mut profile = <Profile as Deserialize>::deserialize(&request).map_err(|e| {
        let error = ApiError::bad("invalid_profile", e.to_string());
        match profile_field(&request, &e.to_string()) {
            Some(field) => error.field(field),
            None => error,
        }
    })?;
    if let Ok(env_state) = api.0.environment.load() {
        apply_env_session_defaults(&mut profile, &env_state, &request);
    }
    profile
        .check()
        .map_err(|e| ApiError::bad("invalid_profile", e.message).field(e.field))?;
    if let Profile::Dds { xml: Some(xml), .. } = &profile {
        // Only local, operator-provisioned files. No URLs, absolute paths or traversal.
        check_xml_name(xml).map_err(|e| e.field("xml"))?;
    }
    if let Profile::DdsTopics(topics) = &profile {
        check_documents(&topics.documents)?;
    }
    if api.0.manager.is_full() {
        return Err(ApiError::conflict("session_limit", "too many open sessions").retryable());
    }
    let session = blocking(move || api.0.manager.open(profile)).await??;
    Ok((StatusCode::CREATED, Json(session.info())))
}

/// What this server is and can do.
async fn status(State(api): State<Api>) -> Json<Value> {
    let sessions = api.0.manager.list();
    let active = sessions
        .iter()
        .filter(|s| s.state == SessionState::Active)
        .count();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "api_version": API_VERSION,
        "started_millis": api.0.started_millis,
        "dds_backend": sf_app::dds_backend(),
        "active_sessions": active,
        "transports": ["tcp", "udp", "dds"],
        "capabilities": CAPABILITIES,
        "environment": api.environment_summary(),
    }))
}

/// Active connection mode, environment profile, detected host OS/runtime, and presets.
async fn get_environment(State(api): State<Api>) -> ApiResult<Json<EnvironmentState>> {
    blocking(move || api.0.environment.load())
        .await?
        .map(Json)
        .map_err(Into::into)
}

/// Validates and persists the operator's connection mode and environment network profile.
async fn save_environment(
    State(api): State<Api>,
    Body(mut profile): Body<EnvironmentProfile>,
) -> ApiResult<Json<EnvironmentState>> {
    profile.normalize();
    profile
        .validate()
        .map_err(|e| ApiError::bad("invalid_environment", e.message).field(e.field))?;
    blocking(move || api.0.environment.save(profile))
        .await?
        .map(Json)
        .map_err(Into::into)
}

fn map_patch_error(err: PatchError) -> ApiError {
    match err {
        PatchError::Validation(e) => ApiError::bad("invalid_environment", e.message).field(e.field),
        PatchError::Storage(msg) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage", msg)
        }
    }
}

/// Atomically patches the environment profile (supports explicit `null`, `clear_fields`, `preset`,
/// and reports any `ignored_locked_fields` overridden by active `HORAI_*` env vars).
async fn patch_environment(
    State(api): State<Api>,
    Body(patch): Body<Value>,
) -> ApiResult<Json<EnvironmentState>> {
    blocking(move || api.0.environment.patch(&patch))
        .await?
        .map(Json)
        .map_err(map_patch_error)
}

#[derive(Deserialize, Default)]
struct ResetEnvironmentRequest {
    #[serde(default)]
    preset: Option<String>,
}

/// Resets the environment profile to a named preset or back to the detected default.
async fn reset_environment(
    State(api): State<Api>,
    Body(body): Body<Option<ResetEnvironmentRequest>>,
) -> ApiResult<Json<EnvironmentState>> {
    let preset = body.and_then(|b| b.preset);
    blocking(move || api.0.environment.reset(preset.as_deref()))
        .await?
        .map(Json)
        .map_err(map_patch_error)
}

fn dds_network_from_env(env_state: &EnvironmentState) -> Option<sf_app::DdsNetworkSettings> {
    let net = &env_state.profile.network;
    if net.dds_discovery == DdsDiscoveryMode::LocalOnly {
        return None;
    }
    let multicast_enabled = match net.dds_discovery {
        DdsDiscoveryMode::Unicast => Some(false),
        DdsDiscoveryMode::Multicast => Some(true),
        DdsDiscoveryMode::Auto => Some(net.multicast_enabled),
        DdsDiscoveryMode::LocalOnly => return None,
    };
    let multicast_group = net
        .multicast_group
        .as_deref()
        .and_then(|s| s.trim().parse::<Ipv4Addr>().ok());
    let mtu = net.mtu.or_else(|| {
        (env_state.effective_mtu != sf_app::env_profile::DEFAULT_MTU)
            .then_some(env_state.effective_mtu)
    });
    Some(sf_app::DdsNetworkSettings {
        interface: net.interface.clone(),
        advertised_address: net.advertised_address.clone(),
        multicast_enabled,
        multicast_group,
        unicast_peers: net.unicast_peers.clone(),
        discovery_port: None,
        data_port: net.dds_data_port,
        mtu,
    })
}

/// Applies environment-level data-plane defaults (overlay MTU, data-NIC bind, DDS network
/// settings) without overriding explicit session settings or breaking loopback connections.
/// `request` tells which settings the client gave: also a null one is a choice.
fn apply_env_session_defaults(
    profile: &mut Profile,
    env_state: &EnvironmentState,
    request: &Value,
) {
    let data_ip = env_state
        .resolved_interface_ip
        .as_deref()
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback());

    match profile {
        Profile::Tcp {
            role: sf_app::TcpRole::Client,
            target: Some(target),
            bind,
            ..
        } => {
            if bind.is_none() && !is_loopback_host(target) {
                if let Some(ip) = data_ip {
                    *bind = Some(format!("{ip}:0"));
                }
            }
        }
        Profile::Udp {
            bind,
            target,
            interface,
            ..
        } => {
            if interface.is_none() && !is_loopback_host(target) && !is_loopback_host(bind) {
                if let Some(ip) = data_ip {
                    *interface = Some(ip.to_string());
                }
            }
        }
        Profile::Dds { network, .. } => inherit_dds_network(network, env_state, request),
        Profile::DdsTopics(topics) => {
            // An operator who chose "this computer only" means every client.
            let discovery = env_state.profile.network.dds_discovery;
            if env_state.configured
                && discovery == DdsDiscoveryMode::LocalOnly
                && request.get("local_only").is_none()
                && topics.network.is_none()
            {
                topics.local_only = true;
            }
            if !topics.local_only {
                inherit_dds_network(&mut topics.network, env_state, request);
            }
        }
        _ => {}
    }
}

/// Fills in the settings that `network` of the request does not mention.
fn inherit_dds_network(
    network: &mut Option<sf_app::DdsNetworkSettings>,
    env_state: &EnvironmentState,
    request: &Value,
) {
    let inherited = dds_network_from_env(env_state);
    let Some(net) = network else {
        *network = inherited;
        return;
    };
    let from_env = inherited.unwrap_or_else(|| {
        // Discovery on this computer only says nothing about a session that has its own settings.
        let env = &env_state.profile.network;
        let overlay = env_state.effective_mtu != sf_app::env_profile::DEFAULT_MTU;
        sf_app::DdsNetworkSettings {
            mtu: env
                .mtu
                .or_else(|| overlay.then_some(env_state.effective_mtu)),
            data_port: env.dds_data_port,
            ..Default::default()
        }
    });
    let given = |name: &str| request["network"].get(name).is_some();
    macro_rules! inherit {
        ($($field:ident),*) => {
            $(if !given(stringify!($field)) {
                net.$field = from_env.$field;
            })*
        };
    }
    inherit!(
        interface,
        advertised_address,
        multicast_enabled,
        multicast_group,
        unicast_peers,
        data_port,
        mtu
    );
}

fn is_loopback_host(endpoint: &str) -> bool {
    let host = endpoint
        .rsplit_once(':')
        .map_or(endpoint, |(h, _)| h)
        .trim()
        .trim_matches(|c| c == '[' || c == ']');
    host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Tagged enums report no path, so the usual suspects are looked at one by one.
fn profile_field(request: &Value, message: &str) -> Option<String> {
    if message.contains("missing field") {
        return message.split('`').nth(1).map(str::to_owned);
    }
    if message.contains("variant") {
        let field = if message.contains("crlf") {
            "framing"
        } else if message.contains("server") {
            "role"
        } else if message.contains("subscribe") {
            "topics"
        } else {
            "transport"
        };
        return Some(field.to_owned());
    }
    let groups = request.get("multicast");
    if groups.is_some_and(|v| Vec::<Ipv4Addr>::deserialize(v).is_err()) {
        return Some("multicast".to_owned());
    }
    let adapter = request.get("interface");
    if adapter.is_some_and(|v| Option::<String>::deserialize(v).is_err()) {
        return Some("interface".to_owned());
    }
    ["target", "bind"]
        .into_iter()
        .find(|name| {
            let value = request.get(name);
            value.is_some_and(|v| {
                v.as_str()
                    .map(|s| !sf_app::is_valid_endpoint(s, *name == "bind"))
                    .unwrap_or(true)
            })
        })
        .map(str::to_owned)
}

async fn get_session(
    State(api): State<Api>,
    Route(id): Route<String>,
) -> ApiResult<Json<SessionInfo>> {
    Ok(Json(api.session(&id)?.info()))
}

/// Topics, QoS in use and types of a DDS session by topic.
async fn session_topics(
    State(api): State<Api>,
    Route(id): Route<String>,
) -> ApiResult<Json<Arc<TopicsView>>> {
    let topics = api.session(&id)?.topics();
    topics.map(Json).ok_or_else(|| {
        ApiError::conflict(
            "no_topics",
            "this is not a DDS session that was opened by topic",
        )
    })
}

#[derive(Deserialize)]
struct CloseQuery {
    /// Stop the session but leave its log readable.
    #[serde(default)]
    keep_log: bool,
}

async fn close_session(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<CloseQuery>,
) -> ApiResult<Json<SessionInfo>> {
    blocking(move || {
        let manager = &api.0.manager;
        let closed = if query.keep_log {
            manager.stop(&id)?
        } else {
            manager.close(&id)?
        };
        api.tidy();
        closed
            .map(Json)
            .ok_or_else(|| ApiError::not_found("session", &id))
    })
    .await?
}

#[derive(Serialize)]
struct SessionStats {
    state: SessionState,
    created_millis: u64,
    last_seq: u64,
    #[serde(flatten)]
    stats: Stats,
}

async fn stats(State(api): State<Api>, Route(id): Route<String>) -> ApiResult<Json<SessionStats>> {
    let info = api.session(&id)?.info();
    Ok(Json(SessionStats {
        state: info.state,
        created_millis: info.created_millis,
        last_seq: info.last_seq,
        stats: info.stats,
    }))
}

async fn send(
    State(api): State<Api>,
    Route(id): Route<String>,
    Body(request): Body<SendRequest>,
) -> ApiResult<Json<Ack>> {
    let session = api.session(&id)?;
    let given = request.req_id.clone();
    let outcome = tokio::time::timeout(SEND_TIMEOUT, async {
        let ticket = session.submit(request).await?;
        let req_id = ticket.req_id().to_owned();
        ticket.wait().await.map_err(|e| {
            let mut error = ApiError::from(e);
            let details = error.details.get_or_insert_with(|| json!({}));
            details["req_id"] = req_id.into();
            error
        })
    });
    let Ok(outcome) = outcome.await else {
        return Err(ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "send_timeout",
            "no outcome yet; the message may still be sent, so look for it in the frames",
        )
        .details(json!({"req_id": given})));
    };
    outcome.map(Json)
}

// ---- frames -----------------------------------------------------------------------------------

#[derive(Deserialize)]
struct FramesQuery {
    #[serde(default)]
    after: u64,
    #[serde(default)]
    filter: String,
    limit: Option<usize>,
}

async fn frames(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<FramesQuery>,
) -> ApiResult<Json<FramePage>> {
    let session = api.session(&id)?;
    let filter = Filter::parse(&query.filter)?;
    let limit = query.limit.unwrap_or(DEFAULT_FRAMES).min(MAX_FRAMES);
    blocking(move || session.frames(query.after, limit, &filter))
        .await
        .map(Json)
}

#[derive(Deserialize)]
struct FilterQuery {
    filter: String,
}

/// Tells whether an expression is valid without needing a session.
async fn check_filter(Params(query): Params<FilterQuery>) -> ApiResult<StatusCode> {
    Filter::parse(&query.filter)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn dissection(
    State(api): State<Api>,
    Route((id, seq)): Route<(String, u64)>,
) -> ApiResult<Json<Dissection>> {
    let frame = api.session(&id)?.frame(seq);
    let frame = frame.ok_or_else(|| ApiError::not_found("frame", &seq.to_string()))?;
    blocking(move || dissect(&frame)).await.map(Json)
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    after: u64,
    #[serde(default)]
    filter: String,
}

/// `frame`, `status` and `closed` events carry their sequence number as id, so a client that
/// reconnects with `Last-Event-ID` continues where it stopped. `missed` counts records that were
/// evicted before they could be delivered. After `closed` there is nothing more: reconnecting
/// then yields 204, which ends an `EventSource`.
async fn events(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<EventsQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let session = api.session(&id)?;
    let filter = Filter::parse(&query.filter)?;
    let after = match headers.get("last-event-id") {
        None => query.after,
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| {
                ApiError::bad("invalid_header", "expected a sequence number").field("Last-Event-ID")
            })?,
    };
    let info = session.info();
    if info.state == SessionState::Closed && after >= info.last_seq {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let subscription = session.subscribe(after);
    let pages = stream::unfold(subscription, |mut subscription| async {
        let page = subscription.next().await?;
        Some((page, subscription))
    });
    let events = pages.flat_map(move |page| {
        stream::iter(page_events(&session, &filter, &page)).map(Ok::<_, Infallible>)
    });
    Ok(Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response())
}

fn page_events(session: &SessionHandle, filter: &Filter, page: &Page) -> Vec<Event> {
    let missed = (page.missed > 0).then(|| event("missed", None, &json!({"missed": page.missed})));
    let records = page
        .records
        .iter()
        .filter_map(|record| record_event(session, filter, record));
    missed.into_iter().chain(records).collect()
}

fn record_event(session: &SessionHandle, filter: &Filter, record: &Record) -> Option<Event> {
    let Record { seq, millis, body } = record;
    match body {
        RecordBody::Status { status } => Some(event(
            "status",
            Some(*seq),
            &json!({"seq": seq, "millis": millis, "status": status}),
        )),
        RecordBody::Closed { reason } => Some(event(
            "closed",
            Some(*seq),
            &json!({"seq": seq, "millis": millis, "reason": reason}),
        )),
        RecordBody::Tx { .. } | RecordBody::Rx { .. } | RecordBody::Rejected { .. } => {
            Frame::from_record(session.profile(), session.local_addr(), record)
                .filter(|frame| filter.matches(frame))
                .map(|frame| event("frame", Some(*seq), &frame))
        }
    }
}

fn event(kind: &str, seq: Option<u64>, data: &impl Serialize) -> Event {
    let event = Event::default().event(kind);
    let event = match seq {
        Some(seq) => event.id(seq.to_string()),
        None => event,
    };
    event.json_data(data).expect("plain data")
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Format {
    Csv,
    Json,
}

#[derive(Deserialize)]
struct ExportQuery {
    format: Format,
    #[serde(default)]
    after: u64,
    #[serde(default)]
    filter: String,
    /// Start CSV with a byte order mark; Excel needs it to read UTF-8.
    #[serde(default)]
    bom: bool,
}

/// Everything recorded up to now, sent in pieces because it can be large.
async fn export(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<ExportQuery>,
) -> ApiResult<Response> {
    let session = api.session(&id)?;
    let filter = Arc::new(Filter::parse(&query.filter)?);
    let csv = query.format == Format::Csv;
    let (start, end, kind, extension) = if csv {
        let start = format!("{}{CSV_HEADER}", if query.bom { "\u{feff}" } else { "" });
        (start, "", "text/csv; charset=utf-8", "csv")
    } else {
        ("[".to_owned(), "]", "application/json", "json")
    };
    let last = session.info().last_seq;
    let rows = stream::unfold((query.after, true), move |(after, first)| {
        let (session, filter) = (session.clone(), filter.clone());
        async move {
            if after >= last {
                return None;
            }
            let page = blocking(move || {
                let mut page = session.frames(after, MAX_FRAMES, &filter);
                page.frames.retain(|frame| frame.seq <= last);
                let mut text = String::new();
                for (n, frame) in page.frames.iter().enumerate() {
                    if csv {
                        text += &csv_row(frame);
                    } else {
                        text += if first && n == 0 { "" } else { "," };
                        text += &serde_json::to_string(frame).expect("plain data");
                    }
                }
                (text, page.cursor, first && page.frames.is_empty())
            });
            let (text, cursor, first) = page.await.ok()?;
            Some((text, (cursor, first)))
        }
    });
    let body = stream::once(async { start })
        .chain(rows)
        .chain(stream::once(async move { end.to_owned() }))
        .map(Ok::<_, Infallible>);
    let headers = [
        (header::CONTENT_TYPE, kind.to_owned()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"horai-{id}.{extension}\""),
        ),
    ];
    Ok((headers, Reply::from_stream(body)).into_response())
}

// ---- packets and schemas ----------------------------------------------------------------------

/// Shows what `send` would transmit for the same body.
async fn build_packet(Body(request): Body<SendRequest>) -> ApiResult<Json<Packet>> {
    if let SendRequest {
        text: None,
        json: None,
        hex: None,
        blocks: Some(blocks),
        ..
    } = &request
    {
        return packet::build(blocks, request.checksum)
            .map(Json)
            .map_err(|e| {
                ApiError::bad("invalid_block", &e.message)
                    .field(format!("blocks[{}]", e.block))
                    .details(json!({"block": e.block}))
            });
    }
    request.packet().map(Json).map_err(|e| {
        let error = ApiError::bad("invalid_payload", e.to_string());
        match (&request.hex, &request.json) {
            (Some(_), None) => error.field("hex"),
            (None, Some(_)) => error.field("json"),
            _ => error,
        }
    })
}

#[derive(Deserialize)]
struct ChecksumRequest {
    /// All of them when absent.
    algorithm: Option<Checksum>,
    #[serde(flatten)]
    payload: SendRequest,
}

async fn checksums(Body(mut request): Body<ChecksumRequest>) -> ApiResult<Json<Value>> {
    request.payload.checksum = None;
    let Json(packet) = build_packet(Body(request.payload)).await?;
    let bytes = packet.data.bytes();
    let checksums: Vec<Value> = Checksum::ALL
        .into_iter()
        .filter(|c| request.algorithm.unwrap_or(*c) == *c)
        .map(|c| {
            let hex: Vec<String> = c
                .compute(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            json!({"algorithm": c, "label": c.label(), "hex": hex.join(" ")})
        })
        .collect();
    Ok(Json(json!({"size": bytes.len(), "checksums": checksums})))
}

fn check_xml_name(name: &str) -> ApiResult<()> {
    if dds_schema::valid_file_name(name) {
        return Ok(());
    }
    Err(ApiError::bad(
        "invalid_file_name",
        "expected the name of an .xml, .idl or .msg file, without directories",
    ))
}

/// Documents without content are files of the server, named like the others.
fn check_documents(documents: &[DocumentRef]) -> ApiResult<()> {
    for (i, document) in documents.iter().enumerate() {
        if document.content.is_none() {
            check_xml_name(&document.name).map_err(|e| e.field(format!("documents[{i}].name")))?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct DocumentsRequest {
    documents: Vec<DocumentRef>,
}

/// Lists what QoS and topic documents define together. Problems in them are part of the answer,
/// not an error.
async fn read_documents(Body(request): Body<DocumentsRequest>) -> ApiResult<Json<CatalogInfo>> {
    check_documents(&request.documents)?;
    let catalog = blocking(move || dds_schema::read_catalog(&request.documents)).await?;
    catalog.map(Json).map_err(|e| {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", e.to_string()).field("documents")
    })
}

#[derive(Deserialize)]
struct FileQuery {
    file: String,
    /// Whose writer it is, and domain; without it names are looked up in the whole file.
    participant: Option<String>,
    writer: Option<String>,
}

async fn read_schema(Params(query): Params<FileQuery>) -> ApiResult<Json<SchemaInfo>> {
    let file = query.file;
    check_xml_name(&file).map_err(|e| e.field("file"))?;
    blocking(move || {
        let xml = dds_schema::read_file(&file)
            .map_err(|_| ApiError::not_found("DDS schema file", &file).field("file"))?;
        let participant = query.participant.as_deref();
        parse_xml(&xml, &file, participant, query.writer.as_deref())
    })
    .await?
}

#[derive(Deserialize)]
struct SourceQuery {
    /// Shown as the origin of the schema.
    #[serde(default)]
    source: String,
    /// As for a file.
    participant: Option<String>,
    writer: Option<String>,
}

async fn parse_schema(
    Params(query): Params<SourceQuery>,
    Raw(body): Raw,
) -> ApiResult<Json<SchemaInfo>> {
    let xml = String::from_utf8(body.into())
        .map_err(|_| ApiError::bad("invalid_xml", "the body is not UTF-8"))?;
    blocking(move || {
        let participant = query.participant.as_deref();
        parse_xml(&xml, &query.source, participant, query.writer.as_deref())
    })
    .await?
}

fn parse_xml(
    xml: &str,
    source: &str,
    participant: Option<&str>,
    writer: Option<&str>,
) -> ApiResult<Json<SchemaInfo>> {
    let schema = dds_schema::parse_for_writer(xml, source, participant, writer);
    schema
        .map(Json)
        .map_err(|e| ApiError::bad("invalid_xml", e.to_string()))
}

// ---- samples ----------------------------------------------------------------------------------

#[derive(Serialize)]
struct SampleView {
    #[serde(flatten)]
    info: SampleInfo,
    /// Runnable verification scenario steps for this sample (shared by UI, CLI, and MCP).
    steps: Vec<Step>,
    /// `null` while it is stopped.
    running: Option<RunningSample>,
}

#[derive(Serialize)]
struct SampleViews {
    samples: Vec<SampleView>,
}

async fn list_samples(State(api): State<Api>) -> ApiResult<Json<SampleViews>> {
    let running = blocking(move || api.0.samples.list(&api.0.manager)).await?;
    let samples = SAMPLES
        .into_iter()
        .map(|info| SampleView {
            steps: sample_steps(info.id),
            running: running.iter().find(|r| r.id == info.id).cloned(),
            info,
        })
        .collect();
    Ok(Json(SampleViews { samples }))
}

#[derive(Deserialize)]
struct StartQuery {
    /// Start only the other side; the answer has the profile for the first one.
    #[serde(default)]
    partner_only: bool,
}

/// Opens both ends of a sample on this computer and starts the traffic. Starting a sample that
/// runs returns it.
async fn start_sample(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<StartQuery>,
) -> ApiResult<Json<RunningSample>> {
    blocking(move || {
        let started = api
            .0
            .samples
            .start(&api.0.manager, &id, query.partner_only)?;
        started
            .map(Json)
            .ok_or_else(|| ApiError::not_found("sample", &id))
    })
    .await?
}

/// Closes the sessions of a sample. Has no effect on one that does not run.
async fn stop_sample(State(api): State<Api>, Route(id): Route<String>) -> ApiResult<Json<Value>> {
    if !SAMPLES.iter().any(|s| s.id == id) {
        return Err(ApiError::not_found("sample", &id));
    }
    let stopped = blocking(move || {
        let stopped = api.0.samples.stop(&api.0.manager, &id);
        api.tidy();
        stopped
    });
    Ok(Json(json!({"stopped": stopped.await??})))
}

// ---- scenarios --------------------------------------------------------------------------------

#[derive(Serialize)]
struct Scenarios {
    scenarios: Vec<Scenario>,
}

async fn list_scenarios(State(api): State<Api>) -> ApiResult<Json<Scenarios>> {
    let scenarios = blocking(move || api.0.scenarios.list()).await?;
    let scenarios = scenarios.map_err(|e| ApiError::storage(&e))?;
    Ok(Json(Scenarios { scenarios }))
}

impl Api {
    async fn scenario(&self, name: String) -> ApiResult<Scenario> {
        let api = self.clone();
        blocking(move || {
            let found = api.0.scenarios.get(&name);
            found
                .map_err(|e| ApiError::storage(&e))?
                .ok_or_else(|| ApiError::not_found("scenario", &name))
        })
        .await?
    }
}

async fn get_scenario(
    State(api): State<Api>,
    Route(name): Route<String>,
) -> ApiResult<Json<Scenario>> {
    api.scenario(name).await.map(Json)
}

/// Adds the scenario or replaces the one with the same name.
async fn save_scenario(
    State(api): State<Api>,
    Body(scenario): Body<Scenario>,
) -> ApiResult<(StatusCode, Json<Scenario>)> {
    let saved = scenario.clone();
    let new = blocking(move || api.0.scenarios.save(scenario)).await?;
    let new = new.map_err(|e| match e {
        sf_core::Error::Config(message) => ApiError::bad("invalid_scenario", message).field("name"),
        e => ApiError::storage(&e),
    })?;
    let status = if new {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(saved)))
}

async fn delete_scenario(
    State(api): State<Api>,
    Route(name): Route<String>,
) -> ApiResult<StatusCode> {
    blocking(move || {
        let deleted = api.0.scenarios.delete(&name);
        if deleted.map_err(|e| ApiError::storage(&e))? {
            Ok(StatusCode::NO_CONTENT)
        } else {
            Err(ApiError::not_found("scenario", &name))
        }
    })
    .await?
}

/// Either the steps themselves or the name of a saved scenario.
#[derive(Deserialize)]
struct RunRequest {
    scenario: Option<String>,
    #[serde(default)]
    name: String,
    /// Protocol tag for a run of steps; a saved scenario has its own.
    proto: Option<String>,
    steps: Option<Vec<Step>>,
}

#[derive(Serialize)]
struct RunView {
    run_id: String,
    #[serde(flatten)]
    report: RunReport,
}

async fn run_scenario(
    State(api): State<Api>,
    Route(id): Route<String>,
    Body(request): Body<RunRequest>,
) -> ApiResult<(StatusCode, Json<RunView>)> {
    let session = api.session(&id)?;
    let scenario = match (request.scenario, request.steps) {
        (Some(name), None) => api.scenario(name).await?,
        (None, Some(steps)) => Scenario {
            name: request.name,
            proto: request.proto,
            steps,
        },
        _ => {
            return Err(ApiError::bad(
                "invalid_scenario",
                "give either steps or the name of a saved scenario",
            )
            .field("steps"))
        }
    };
    if scenario.steps.is_empty() {
        return Err(ApiError::bad("invalid_scenario", "there are no steps").field("steps"));
    }
    if session.is_closed() {
        return Err(ApiError::conflict("session_closed", "session is closed"));
    }
    let run = api.start_run(session, scenario)?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

#[derive(Deserialize)]
struct RunsQuery {
    /// Only runs on this session.
    session: Option<String>,
}

/// A run without its steps.
#[derive(Serialize)]
struct RunSummary {
    run_id: String,
    name: String,
    session: String,
    status: RunStatus,
    started_millis: u64,
    elapsed_ms: u64,
    steps: usize,
    passed: usize,
    failed: usize,
    /// What the failed step reported.
    error: Option<String>,
}

#[derive(Serialize)]
struct Runs {
    runs: Vec<RunSummary>,
}

/// Newest first. Runs are kept in memory, up to [`MAX_RUNS`].
async fn list_runs(State(api): State<Api>, Params(query): Params<RunsQuery>) -> Json<Runs> {
    let runs = lock(&api.0.runs);
    let reports = runs.iter().rev().map(|(id, run)| match run {
        Run::Live(run) => (id, run.report()),
        Run::Done(report) => (id, report.clone()),
    });
    let wanted =
        reports.filter(|(_, r)| [None, Some(&r.session)].contains(&query.session.as_ref()));
    let runs = wanted.map(|(id, report)| RunSummary {
        run_id: id.clone(),
        status: report.status,
        started_millis: report.started_millis,
        elapsed_ms: report.elapsed_ms,
        steps: report.steps.len(),
        passed: report.passed,
        failed: report.failed,
        error: report.steps.into_iter().find_map(|step| step.error),
        name: report.name,
        session: report.session,
    });
    Json(Runs {
        runs: runs.collect(),
    })
}

#[derive(Deserialize)]
struct RunQuery {
    /// Answer once the run has finished, or after this time.
    #[serde(default)]
    wait_ms: u64,
}

async fn get_run(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<RunQuery>,
) -> ApiResult<Json<RunView>> {
    let mut live = None;
    let view = api.with_run(&id, |run| live = Some(run.clone()))?;
    let wait = Duration::from_millis(query.wait_ms).min(MAX_RUN_WAIT);
    match live {
        Some(run) if !wait.is_zero() => {
            let report = blocking(move || run.wait(wait)).await?;
            Ok(Json(RunView { run_id: id, report }))
        }
        _ => Ok(Json(view)),
    }
}

/// Has no effect on a run that already finished.
async fn control_run(
    State(api): State<Api>,
    Route((id, action)): Route<(String, String)>,
) -> ApiResult<Json<RunView>> {
    let act = match action.as_str() {
        "stop" => ScenarioRun::stop,
        "pause" => ScenarioRun::pause,
        "resume" => ScenarioRun::resume,
        _ => return Err(ApiError::not_found("run action", &action)),
    };
    api.with_run(&id, act).map(Json)
}

#[derive(Serialize)]
struct RecordView {
    recording: bool,
    /// Protocol of the session, to save the steps with.
    proto: &'static str,
    #[serde(flatten)]
    content: Recording,
}

/// The recording so far.
async fn record_state(
    State(api): State<Api>,
    Route(id): Route<String>,
) -> ApiResult<Json<RecordView>> {
    let proto = api.session(&id)?.profile().transport();
    let recorder = lock(&api.0.recorders).get(&id).cloned();
    let recording = recorder.is_some();
    let content =
        blocking(move || recorder.map_or_else(Recording::default, |r| r.recording())).await?;
    Ok(Json(RecordView {
        recording,
        proto,
        content,
    }))
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum RecordMode {
    #[default]
    New,
    /// Continue the last recording of the session, if there is one.
    Append,
}

#[derive(Deserialize)]
struct RecordQuery {
    #[serde(default)]
    mode: RecordMode,
}

async fn record_start(
    State(api): State<Api>,
    Route(id): Route<String>,
    Params(query): Params<RecordQuery>,
) -> ApiResult<Json<RecordView>> {
    let session = api.session(&id)?;
    if session.is_closed() {
        return Err(ApiError::conflict("session_closed", "session is closed"));
    }
    api.tidy();
    let mut recorders = lock(&api.0.recorders);
    if recorders.contains_key(&id) {
        let message = "this session is already being recorded";
        return Err(ApiError::conflict("already_recording", message));
    }
    let before = lock(&api.0.recorded).remove(&id);
    let before = before.filter(|_| query.mode == RecordMode::Append);
    let content = before.unwrap_or_default();
    let proto = session.profile().transport();
    recorders.insert(id, Recorder::resume(session, content.clone()));
    Ok(Json(RecordView {
        recording: true,
        proto,
        content,
    }))
}

async fn record_stop(
    State(api): State<Api>,
    Route(id): Route<String>,
) -> ApiResult<Json<RecordView>> {
    let proto = api.session(&id)?.profile().transport();
    let recorder = lock(&api.0.recorders)
        .remove(&id)
        .ok_or_else(|| ApiError::conflict("not_recording", "this session is not being recorded"))?;
    let content = blocking(move || recorder.recording()).await?;
    lock(&api.0.recorded).insert(id, content.clone());
    Ok(Json(RecordView {
        recording: false,
        proto,
        content,
    }))
}
