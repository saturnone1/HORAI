//! A session owns one synchronous transport. The caller drives polling.
pub mod dds_schema;
mod dds_xml;
pub mod dissect;
pub mod env_profile;
pub mod export;
pub mod filter;
pub mod firewall;
pub mod frame;
pub mod manager;
pub mod packet;
pub mod samples;
pub mod scenario;
pub mod store;
mod topics;

pub use topics::{
    DdsNetworkSettings, Direction, DocumentRef, TopicChoice, TopicsProfile, TopicsView,
};

use serde::{ser::SerializeStruct, Deserialize, Deserializer, Serialize, Serializer};
use sf_core::{
    wire::{Codec, Endian, Framing},
    Error, Event, Payload, Result, Status, Transport,
};
use sf_dds::{DdsConfig, DdsTransport};
use sf_tcp::{TcpConfig, TcpMode, TcpTransport};
use sf_udp::{UdpConfig, UdpTransport};
use std::{
    borrow::Cow,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TcpFraming {
    #[default]
    Lf,
    Crlf,
    Raw,
    Len2be,
    Len4be,
}

impl TcpFraming {
    pub fn to_wire(self) -> Framing {
        match self {
            Self::Lf => Framing::newline_delimited(),
            Self::Crlf => Framing::Delimited {
                delimiter: vec![b'\r', b'\n'],
                max_len: 1 << 20,
            },
            Self::Raw => Framing::Raw,
            Self::Len2be => Framing::LengthPrefixed {
                width: 2,
                endian: Endian::Big,
                max_len: 65535,
            },
            Self::Len4be => Framing::LengthPrefixed {
                width: 4,
                endian: Endian::Big,
                max_len: 1 << 20,
            },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TcpRole {
    #[default]
    Client,
    /// Accepts any number of clients. The session goes on when they leave, and a message
    /// without a destination goes to all of them.
    Server,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase", remote = "Self")]
pub enum Profile {
    Tcp {
        #[serde(default)]
        role: TcpRole,
        /// Required for a client, refused for a server. Accepts `ip:port` or `hostname:port`.
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        framing: TcpFraming,
        /// Required for a server; port 0 picks a free one. Accepts `ip:port` or `hostname:port`.
        #[serde(default)]
        bind: Option<String>,
    },
    Udp {
        /// Local `ip:port` or `hostname:port`.
        bind: String,
        /// Remote `ip:port` or `hostname:port`.
        target: String,
        /// Groups to join.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        multicast: Vec<Ipv4Addr>,
        /// IPv4 address or OS interface name (e.g. `eth0`, `net1`) of the adapter for multicast;
        /// without it the one `bind` names, else the choice of the system.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interface: Option<String>,
        /// Allows broadcast destinations. Several sessions can then share the port of `bind`,
        /// as they can with multicast.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        broadcast: bool,
    },
    Dds {
        /// Name of a file. Without one, `xml_content` is the document.
        #[serde(default)]
        xml: Option<String>,
        /// DDS XML or IDL. Never reported back: it can be large.
        #[serde(default, skip_serializing)]
        xml_content: Option<String>,
        participant: String,
        writer: String,
        reader: String,
        /// `Library::Profile` for the writer and the reader instead of the QoS in the XML.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qos: Option<String>,
        /// Optional environment-specific RTPS network transport settings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<DdsNetworkSettings>,
    },
    /// DDS by topic: `"transport": "dds"` with `topics`. The session creates the participant,
    /// writers and readers it needs.
    #[serde(rename = "dds", skip_deserializing)]
    DdsTopics(TopicsProfile),
}

impl Serialize for Profile {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Profile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let by_topic = value["transport"] == "dds" && value.get("topics").is_some();
        let profile = if by_topic {
            TopicsProfile::deserialize(value).map(Self::DdsTopics)
        } else {
            Self::deserialize(value)
        };
        profile.map_err(serde::de::Error::custom)
    }
}

impl Profile {
    /// `tcp`, `udp` or `dds`, as scenarios are tagged.
    pub fn transport(&self) -> &'static str {
        match self {
            Self::Tcp { .. } => "tcp",
            Self::Udp { .. } => "udp",
            Self::Dds { .. } | Self::DdsTopics(_) => "dds",
        }
    }
}

/// A setting that does not fit the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileError {
    pub field: &'static str,
    pub message: String,
}

/// `rtps` for the built-in implementation, `connext` for RTI Connext.
pub fn dds_backend() -> &'static str {
    match sf_dds::backend_name() {
        "RTI Connext" => "connext",
        _ => "rtps",
    }
}

/// Validates `ip:port` (IPv4 or `[IPv6]:port`) or `hostname:port` syntax.
pub fn is_valid_endpoint(value: &str, allow_port_zero: bool) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return false;
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return allow_port_zero || addr.port() > 0;
    }
    let Some((host, port)) = trimmed.rsplit_once(':') else {
        return false;
    };
    let port_ok = port.parse::<u16>().is_ok_and(|p| allow_port_zero || p > 0);
    !host.is_empty()
        && !host.contains(':')
        && port_ok
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Profile {
    /// Finds what the types alone cannot rule out. [`open`](Self::open) does this too.
    pub fn check(&self) -> std::result::Result<(), ProfileError> {
        let error = |field, message: String| Err(ProfileError { field, message });
        match self {
            Self::Tcp {
                role: TcpRole::Client,
                target,
                bind,
                ..
            } => {
                let Some(target) = target.as_deref().map(str::trim).filter(|s| !s.is_empty())
                else {
                    return error("target", "a tcp client needs a target".into());
                };
                if !is_valid_endpoint(target, false) {
                    return error(
                        "target",
                        format!("invalid socket address syntax '{target}': expected host:port"),
                    );
                }
                if let Some(bind) = bind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if !is_valid_endpoint(bind, true) {
                        return error(
                            "bind",
                            format!("invalid socket address syntax '{bind}': expected host:port"),
                        );
                    }
                }
                Ok(())
            }
            Self::Tcp {
                role: TcpRole::Server,
                target,
                bind,
                ..
            } => {
                if target.is_some() {
                    let message = "a tcp server has no target; send with 'to' to reach one client";
                    return error("target", message.into());
                }
                let Some(bind) = bind.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    return error("bind", "a tcp server needs an address to bind to".into());
                };
                if !is_valid_endpoint(bind, true) {
                    return error(
                        "bind",
                        format!("invalid socket address syntax '{bind}': expected host:port"),
                    );
                }
                Ok(())
            }
            Self::Udp {
                bind,
                target,
                multicast,
                interface,
                broadcast,
            } => {
                let bind = bind.trim();
                let target = target.trim();
                if !is_valid_endpoint(bind, true) {
                    return error(
                        "bind",
                        format!("invalid socket address syntax '{bind}': expected host:port"),
                    );
                }
                if !is_valid_endpoint(target, true) {
                    return error(
                        "target",
                        format!("invalid socket address syntax '{target}': expected host:port"),
                    );
                }
                let bind_addr = bind.parse::<SocketAddr>().ok();
                let target_addr = target.parse::<SocketAddr>().ok();
                if let Some(t_addr) = target_addr {
                    let limited = SocketAddr::from((Ipv4Addr::BROADCAST, t_addr.port()));
                    if t_addr == limited && !broadcast {
                        let message =
                            "255.255.255.255 is a broadcast address; set broadcast to true";
                        return error("broadcast", message.into());
                    }
                }
                if *broadcast
                    && (bind_addr.is_some_and(|a| !a.is_ipv4())
                        || target_addr.is_some_and(|a| !a.is_ipv4()))
                {
                    return error("broadcast", "broadcast needs IPv4 addresses".into());
                }
                if let Some(iface) = interface
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if bind_addr.is_some_and(|a| !a.is_ipv4()) {
                        return error("interface", "an adapter can only be chosen for IPv4".into());
                    }
                    if env_profile::resolve_interface_ipv4(iface).is_none() {
                        return error(
                            "interface",
                            format!(
                                "network interface '{iface}' could not be resolved to an IPv4 address"
                            ),
                        );
                    }
                }
                if let Some(group) = multicast.iter().find(|group| !group.is_multicast()) {
                    return error("multicast", format!("{group} is not a multicast address"));
                }
                if !multicast.is_empty() && bind_addr.is_some_and(|a| !a.is_ipv4()) {
                    return error("bind", "multicast needs an IPv4 address to bind to".into());
                }
                Ok(())
            }
            Self::Dds {
                xml,
                xml_content,
                network,
                ..
            } => {
                if xml.is_some() == xml_content.is_some() {
                    return error("xml", "give either xml or xml_content".into());
                }
                if let Some(network) = network {
                    network.check()?;
                }
                Ok(())
            }
            Self::DdsTopics(profile) => profile.check(),
        }
    }

    pub fn open(self) -> Result<Session> {
        self.check().map_err(|e| Error::Config(e.message))?;
        let mut dds = None;
        let endpoint = match &self {
            Self::Dds { writer, .. } => writer.clone(),
            _ => "message".to_owned(),
        };
        let mut local = None;
        let mut outlives_peers = false;
        let transport: Box<dyn Transport> = match self {
            Self::Tcp {
                role,
                target,
                framing,
                bind,
            } => {
                outlives_peers = role == TcpRole::Server;
                let clean = |address: Option<String>| {
                    address
                        .map(|a| a.trim().to_owned())
                        .filter(|a| !a.is_empty())
                };
                let mode = match role {
                    TcpRole::Client => TcpMode::Client {
                        addr: clean(target).unwrap_or_default(),
                        bind: clean(bind),
                    },
                    TcpRole::Server => TcpMode::Server {
                        bind: clean(bind).unwrap_or_default(),
                    },
                };
                let tcp = TcpTransport::open(TcpConfig {
                    endpoint: endpoint.clone(),
                    mode,
                    framing: framing.to_wire(),
                    codec: Codec::Raw,
                    connect_timeout_ms: 3000,
                })?;
                local = tcp.local_addr();
                Box::new(tcp)
            }
            Self::Udp {
                bind,
                target,
                multicast,
                interface,
                broadcast,
            } => {
                let resolved_interface = match interface
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(iface) => {
                        Some(env_profile::resolve_interface_ipv4(iface).ok_or_else(|| {
                            Error::Config(format!(
                                "network interface '{iface}' could not be resolved to an IPv4 address"
                            ))
                        })?)
                    }
                    None => None,
                };
                let socket = UdpTransport::open(UdpConfig {
                    endpoint: endpoint.clone(),
                    bind: bind.trim().to_owned(),
                    target: Some(target.trim().to_owned()),
                    multicast_groups: multicast,
                    multicast_loopback: true,
                    interface: resolved_interface,
                    broadcast,
                    codec: Codec::Raw,
                })?;
                local = Some(socket.local_addr());
                Box::new(socket)
            }
            Self::Dds {
                xml,
                xml_content,
                participant,
                writer,
                reader,
                qos,
                network,
            } => {
                let source = dds_xml::Source::prepare(
                    xml.as_deref(),
                    xml_content,
                    qos.as_deref(),
                    dds_xml::Endpoints {
                        participant: &participant,
                        writer: writer.trim(),
                        reader: reader.trim(),
                    },
                )?;
                let network = network
                    .as_ref()
                    .map(|n| n.to_dds_config(false))
                    .transpose()?;
                let config = DdsConfig {
                    xml_path: source.path().into(),
                    participant: source.participant(participant),
                    writers: if writer.trim().is_empty() {
                        vec![]
                    } else {
                        vec![writer]
                    },
                    readers: if reader.trim().is_empty() {
                        vec![]
                    } else {
                        vec![reader]
                    },
                    network,
                };
                Box::new(DdsTransport::open(config)?)
            }
            // Always the built-in implementation: only it takes types without a file for them.
            Self::DdsTopics(profile) => {
                let (config, view) = profile.prepare()?;
                dds = Some(Arc::new(view));
                Box::new(sf_dds::rtps::RtpsTransport::open_topics(config)?)
            }
        };
        Ok(Session {
            waker: transport.waker(),
            transport,
            endpoint,
            local,
            outlives_peers,
            dds,
            received: 0,
            sent: 0,
        })
    }
}

/// Payload bytes, kept once and rendered as `size`, `text` and `hex` only when serialized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data(Arc<[u8]>);

impl Data {
    /// The wire payload for TCP/UDP, the JSON text for DDS.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
    /// Lossy: bytes that are not UTF-8 are only exact in [`hex`](Self::hex).
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }
    /// Lowercase, space separated.
    pub fn hex(&self) -> String {
        to_hex(&self.0)
    }
}

impl From<Vec<u8>> for Data {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes.into())
    }
}

impl Serialize for Data {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut data = serializer.serialize_struct("Data", 3)?;
        data.serialize_field("size", &self.0.len())?;
        data.serialize_field("text", &self.text())?;
        data.serialize_field("hex", &self.hex())?;
        data.end()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    pub sequence: u64,
    pub millis: u64,
    pub source: String,
    /// Only for DDS by topic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dds: Option<SampleMeta>,
    #[serde(flatten)]
    pub data: Data,
}

/// What DDS tells about a received sample besides its data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SampleMeta {
    #[serde(flatten)]
    pub info: sf_core::SampleInfo,
    /// When the writer sent it, by its own clock: Unix time in microseconds.
    pub source_micros: Option<i64>,
}

/// What [`Session::poll`] observed.
#[derive(Debug)]
pub enum SessionEvent {
    Sample(Sample),
    /// Connection, discovery and warning notices. The session stays usable.
    Status(Status),
}

/// Parses "48 65 6c", "4865-6C" or "0x48,0x65" into bytes.
pub fn parse_hex(input: &str) -> Result<Vec<u8>> {
    let digits: String = input
        .replace("0x", " ")
        .replace("0X", " ")
        .chars()
        .filter(|c| !c.is_whitespace() && !",:-".contains(*c))
        .collect();
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err(Error::Codec("hex".into()));
    }
    Ok((0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).expect("validated hex"))
        .collect())
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity((bytes.len() * 3).saturating_sub(1));
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        out.push(DIGITS[usize::from(b >> 4)]);
        out.push(DIGITS[usize::from(b & 0x0f)]);
    }
    // Only ASCII digits and spaces were written.
    String::from_utf8(out).unwrap_or_default()
}

pub struct Session {
    transport: Box<dyn Transport>,
    endpoint: String,
    local: Option<SocketAddr>,
    waker: Option<sf_core::Waker>,
    /// A server: a client that leaves does not end the session.
    outlives_peers: bool,
    dds: Option<Arc<TopicsView>>,
    received: u64,
    sent: u64,
}

impl Session {
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
    /// The topics and types of a DDS session by topic.
    pub fn topics(&self) -> Option<Arc<TopicsView>> {
        self.dds.clone()
    }
    /// Interrupts a `poll` in progress from another thread, when the transport allows it.
    pub fn waker(&self) -> Option<sf_core::Waker> {
        self.waker.clone()
    }
    pub fn send(&mut self, text: &str) -> Result<u64> {
        self.send_bytes(text.as_bytes())
    }
    /// Sends raw bytes (TCP/UDP). DDS only accepts a JSON document.
    pub fn send_bytes(&mut self, bytes: &[u8]) -> Result<u64> {
        self.send_bytes_to(bytes, None)
    }
    /// Sends raw bytes with an optional destination peer override (e.g. UDP datagram target).
    pub fn send_bytes_to(&mut self, bytes: &[u8], to: Option<&str>) -> Result<u64> {
        let payload = match self.transport.capabilities().kind {
            sf_core::TransportKind::Dds => Payload::Structured(
                serde_json::from_slice(bytes).map_err(|e| Error::Codec(e.to_string()))?,
            ),
            _ => Payload::Bytes(bytes.to_vec()),
        };
        self.transport.send(&self.endpoint, &payload, to)?;
        self.sent += 1;
        Ok(self.sent)
    }
    /// Waits up to `timeout` for one event. `Err` means the session is over; adapter
    /// warnings are not errors and arrive as [`SessionEvent::Status`].
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<SessionEvent>> {
        match self.transport.poll(timeout)? {
            Some(Event::Message(message)) => {
                self.received += 1;
                let bytes = match message.payload {
                    Payload::Bytes(bytes) => bytes,
                    Payload::Structured(value) => value.to_string().into_bytes(),
                };
                Ok(Some(SessionEvent::Sample(Sample {
                    sequence: self.received,
                    millis: message
                        .received_at
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    source: message.peer.unwrap_or(message.endpoint),
                    dds: message.sample.map(|info| SampleMeta {
                        info,
                        source_micros: message.source_time.map(|t| t.nanos / 1000),
                    }),
                    data: Data::from(bytes),
                })))
            }
            Some(Event::Status(Status::Disconnected { .. })) if !self.outlives_peers => {
                Err(Error::Closed)
            }
            Some(Event::Status(status)) => Ok(Some(SessionEvent::Status(status))),
            Some(Event::Wake) | None => Ok(None),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.transport.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::{
        Capabilities, Discovery, Message, QosModel, TimeDomain, TransportKind, TypeModel,
    };
    use std::collections::VecDeque;

    /// Replays scripted events and echoes whatever is sent.
    struct Scripted {
        caps: Capabilities,
        events: VecDeque<Event>,
    }

    impl Transport for Scripted {
        fn capabilities(&self) -> &Capabilities {
            &self.caps
        }
        fn send(&mut self, endpoint: &str, payload: &Payload, _to: Option<&str>) -> Result<()> {
            self.events.push_back(Event::Message(Message {
                endpoint: endpoint.into(),
                payload: payload.clone(),
                peer: None,
                received_at: std::time::SystemTime::now(),
                source_time: None,
                sample: None,
            }));
            Ok(())
        }
        fn poll(&mut self, _timeout: Duration) -> Result<Option<Event>> {
            Ok(self.events.pop_front())
        }
        fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn scripted(statuses: Vec<Status>) -> Session {
        Session {
            transport: Box::new(Scripted {
                caps: Capabilities {
                    kind: TransportKind::Udp,
                    discovery: Discovery::AddressOrGroup,
                    types: TypeModel::FramedBytes,
                    qos: QosModel::SocketOptions,
                    time: TimeDomain::None,
                    supports_structured_payload: false,
                    supports_multiple_peers: true,
                },
                events: statuses.into_iter().map(Event::Status).collect(),
            }),
            endpoint: "message".into(),
            local: None,
            waker: None,
            outlives_peers: false,
            dds: None,
            received: 0,
            sent: 0,
        }
    }

    #[test]
    fn statuses_are_forwarded_and_a_warning_does_not_end_the_session() {
        let statuses = vec![
            Status::Connected {
                peer: "127.0.0.1:9".into(),
            },
            Status::Matched {
                endpoint: "P::W".into(),
                count: 1,
            },
            Status::Warning("recv failed".into()),
        ];
        let mut session = scripted(statuses.clone());
        for expected in statuses {
            match session.poll(Duration::ZERO).unwrap() {
                Some(SessionEvent::Status(status)) => assert_eq!(status, expected),
                other => panic!("expected {expected:?}, got {other:?}"),
            }
        }

        assert_eq!(session.send("still alive").unwrap(), 1);
        match session.poll(Duration::ZERO).unwrap() {
            Some(SessionEvent::Sample(sample)) => assert_eq!(sample.data.text(), "still alive"),
            other => panic!("expected the echo, got {other:?}"),
        }
    }

    #[test]
    fn disconnect_still_ends_the_session() {
        let mut session = scripted(vec![Status::Disconnected { peer: "p".into() }]);
        assert!(matches!(session.poll(Duration::ZERO), Err(Error::Closed)));
    }

    #[test]
    fn status_json_is_structured() {
        assert_eq!(
            serde_json::to_value(Status::Warning("w".into())).unwrap(),
            serde_json::json!({"state": "warning", "detail": "w"})
        );
        assert_eq!(
            serde_json::to_value(Status::Connected { peer: "p".into() }).unwrap(),
            serde_json::json!({"state": "connected", "detail": {"peer": "p"}})
        );
    }
}
