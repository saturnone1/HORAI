//! Transport-neutral contract for Signal Forge.
//!
//! This crate deliberately does **not** pretend DDS, HLA, TCP and UDP are the
//! same thing. It defines only what every adapter really shares (lifecycle,
//! an event stream, an envelope) and makes the differences explicit through
//! [`Capabilities`] so the UI can adapt instead of lying.

pub mod events;
pub mod wire;

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("unknown endpoint: {0}")]
    UnknownEndpoint(String),
    #[error("codec: {0}")]
    Codec(String),
    #[error("{feature} is not supported by the {kind:?} transport")]
    Unsupported {
        kind: TransportKind,
        feature: &'static str,
    },
    #[error("transport closed")]
    Closed,
    #[error("{0}")]
    Backend(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    Dds,
    /// HLA RTI (e.g. MAK RTI). Planned; no adapter yet.
    Hla,
    Tcp,
    Udp,
}

/// How peers/endpoints find each other. These are different mechanisms, not variants of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Discovery {
    /// DDS: automatic (SPDP/SEDP), driven by domain id + QoS/peer settings.
    Automatic,
    /// HLA: federation execution join; membership managed by the RTI.
    Federation,
    /// TCP: explicit address (connect) or listener (accept).
    ExplicitAddress,
    /// UDP: bind/target address or multicast group.
    AddressOrGroup,
}

/// How message structure is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeModel {
    /// DDS: types from XML (DynamicData); self-describing at the API level.
    XmlDynamicTypes,
    /// HLA: FOM/FDD XML (object classes, interactions).
    FomXml,
    /// TCP/UDP: bytes with a user-defined framing and codec.
    FramedBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QosModel {
    /// DDS: rich, per-entity QoS profiles from XML.
    DdsProfiles,
    /// HLA: transportation/ordering types, no DDS-like QoS.
    HlaTransportation,
    /// TCP: ordered reliable stream; UDP: best effort. Only socket options.
    SocketOptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeDomain {
    /// Wall clock stamped by the sender (DDS source timestamp).
    SourceWallClock,
    /// HLA logical/federation time. NOT comparable to wall clock.
    HlaLogical,
    /// No sender time exists; only local receive time is valid.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub kind: TransportKind,
    pub discovery: Discovery,
    pub types: TypeModel,
    pub qos: QosModel,
    pub time: TimeDomain,
    pub supports_structured_payload: bool,
    pub supports_multiple_peers: bool,
}

/// Message body. Structured payloads are used where the transport knows the type (DDS, HLA);
/// raw bytes where it does not (TCP/UDP without a codec).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "lowercase")]
pub enum Payload {
    Structured(serde_json::Value),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceTime {
    pub domain: TimeDomain,
    pub nanos: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Endpoint name chosen at `open` time (topic alias, socket alias, ...).
    pub endpoint: String,
    pub payload: Payload,
    /// Remote peer when the transport has one (socket address); `None` for DDS.
    pub peer: Option<String>,
    #[serde(skip, default = "SystemTime::now")]
    pub received_at: SystemTime,
    pub source_time: Option<SourceTime>,
    /// What DDS says about a sample besides its data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleInfo {
    pub topic: String,
    /// GUID of the data writer, as hex.
    pub writer: Option<String>,
    /// `alive`, `disposed` or `no_writers`.
    pub instance_state: InstanceState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Alive,
    Disposed,
    NoWriters,
}

/// Which side of a topic a DDS status is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Publish,
    Subscribe,
}

/// Serialized as `{"state": "warning", "detail": ...}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "lowercase")]
pub enum Status {
    Connected {
        peer: String,
    },
    Disconnected {
        peer: String,
    },
    /// DDS publication/subscription matched. Not meaningful for TCP/UDP.
    Matched {
        endpoint: String,
        count: u32,
    },
    /// How many data readers (for `publish`) or data writers a topic is matched with now.
    #[serde(rename = "peers")]
    Peers {
        topic: String,
        side: Side,
        count: u32,
    },
    /// Another participant has this topic with QoS that does not fit, so no data flows.
    #[serde(rename = "qos_mismatch")]
    QosMismatch {
        topic: String,
        side: Side,
        /// Names of the policies, such as `reliability`.
        policies: Vec<String>,
        /// Endpoints refused so far.
        count: u32,
    },
    /// Nothing was sent or received for longer than the deadline of the QoS.
    #[serde(rename = "deadline_missed")]
    DeadlineMissed {
        topic: String,
        side: Side,
        count: u32,
    },
    Warning(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Message(Message),
    Status(Status),
    /// Nothing happened; `poll` returns early because the session has something else to do.
    Wake,
}

/// Interrupts a `poll` that is waiting. Safe to call from any thread.
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Lifecycle + event stream shared by all adapters. Endpoint configuration is
/// adapter-specific (typed config structs in each adapter crate), because a DDS
/// topic and a TCP stream do not share a meaningful configuration shape.
pub trait Transport: Send {
    fn capabilities(&self) -> &Capabilities;
    /// Send `payload` on a previously opened endpoint. `to` selects one peer where
    /// the transport supports it; `None` means "all/default".
    fn send(&mut self, endpoint: &str, payload: &Payload, to: Option<&str>) -> Result<()>;
    /// Wait up to `timeout` for the next event.
    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>>;
    /// Wakes a `poll` in progress, if the transport can be woken. Without it, `poll` runs until
    /// its timeout or its next event.
    fn waker(&self) -> Option<Waker> {
        None
    }
    fn close(&mut self) -> Result<()>;
}
