//! A session owns one synchronous transport. The caller drives polling.
pub mod packet;

use serde::{Deserialize, Serialize};
use sf_core::{
    wire::{Codec, Endian, Framing},
    Error, Event, Payload, Result, Status, Transport,
};
use sf_dds::{DdsConfig, DdsTransport};
use sf_tcp::{TcpConfig, TcpMode, TcpTransport};
use sf_udp::{UdpConfig, UdpTransport};
use std::{
    collections::VecDeque,
    net::SocketAddr,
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Profile {
    Tcp {
        target: SocketAddr,
        #[serde(default)]
        framing: TcpFraming,
        #[serde(default)]
        bind: Option<SocketAddr>,
    },
    Udp {
        bind: SocketAddr,
        target: SocketAddr,
    },
    Dds {
        xml: String,
        participant: String,
        writer: String,
        reader: String,
    },
}

impl Profile {
    pub fn open(self) -> Result<Session> {
        let endpoint = match &self {
            Self::Dds { writer, .. } => writer.clone(),
            _ => "message".to_owned(),
        };
        let mut local = None;
        let _ = &local;
        let transport: Box<dyn Transport> = match self {
            Self::Tcp {
                target,
                framing,
                bind,
            } => {
                let tcp = TcpTransport::open(TcpConfig {
                    endpoint: endpoint.clone(),
                    mode: TcpMode::Client {
                        addr: target.to_string(),
                        bind: bind.map(|b| b.to_string()),
                    },
                    framing: framing.to_wire(),
                    codec: Codec::Raw,
                    connect_timeout_ms: 3000,
                })?;
                local = tcp.local_addr();
                Box::new(tcp)
            }
            Self::Udp { bind, target } => {
                let socket = UdpTransport::open(UdpConfig {
                    endpoint: endpoint.clone(),
                    bind: bind.to_string(),
                    target: Some(target.to_string()),
                    multicast_groups: vec![],
                    multicast_loopback: true,
                    codec: Codec::Raw,
                })?;
                local = Some(socket.local_addr());
                Box::new(socket)
            }
            Self::Dds {
                xml,
                participant,
                writer,
                reader,
            } => {
                let config = DdsConfig {
                    xml_path: xml.into(),
                    participant,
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
                };
                Box::new(DdsTransport::open(config)?)
            }
        };
        Ok(Session {
            transport,
            endpoint,
            local,
            received: 0,
            sent: 0,
            history: VecDeque::new(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Sample {
    pub sequence: u64,
    pub millis: u128,
    pub source: String,
    pub text: String,
    /// Payload size in bytes (the wire bytes for TCP/UDP, the JSON text for DDS).
    pub size: usize,
    /// Lowercase hex of the exact payload bytes, so non-UTF-8 data is not lost to `text`.
    pub hex: String,
}

/// What [`Session::poll`] observed.
#[derive(Debug)]
pub enum SessionEvent<'a> {
    Sample(&'a Sample),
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
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Session {
    transport: Box<dyn Transport>,
    endpoint: String,
    local: Option<SocketAddr>,
    received: u64,
    sent: u64,
    history: VecDeque<Sample>,
}

impl Session {
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
    pub fn history(&self) -> &VecDeque<Sample> {
        &self.history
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
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<SessionEvent<'_>>> {
        match self.transport.poll(timeout)? {
            Some(Event::Message(message)) => {
                self.received += 1;
                if self.history.len() == 50 {
                    self.history.pop_front();
                }
                let raw = match &message.payload {
                    Payload::Bytes(bytes) => bytes.clone(),
                    Payload::Structured(value) => value.to_string().into_bytes(),
                };
                self.history.push_back(Sample {
                    size: raw.len(),
                    hex: to_hex(&raw),
                    sequence: self.received,
                    millis: message
                        .received_at
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis(),
                    source: message.peer.unwrap_or(message.endpoint),
                    text: match message.payload {
                        Payload::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                        Payload::Structured(value) => value.to_string(),
                    },
                });
                Ok(self.history.back().map(SessionEvent::Sample))
            }
            Some(Event::Status(Status::Disconnected { .. })) => Err(Error::Closed),
            Some(Event::Status(status)) => Ok(Some(SessionEvent::Status(status))),
            None => Ok(None),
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
            received: 0,
            sent: 0,
            history: VecDeque::new(),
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
            Some(SessionEvent::Sample(sample)) => assert_eq!(sample.text, "still alive"),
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
