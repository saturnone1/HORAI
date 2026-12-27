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
                    writers: vec![writer],
                    readers: vec![reader],
                };
                #[cfg(feature = "connext")]
                {
                    Box::new(DdsTransport::open(config)?)
                }
                #[cfg(not(feature = "connext"))]
                {
                    return Err(DdsTransport::open(config).err().expect("disabled adapter"));
                }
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
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<&Sample>> {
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
                Ok(self.history.back())
            }
            Some(Event::Status(Status::Disconnected { .. })) => Err(Error::Closed),
            Some(Event::Status(Status::Warning(reason))) => Err(Error::Backend(reason)),
            _ => Ok(None),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.transport.close();
    }
}
