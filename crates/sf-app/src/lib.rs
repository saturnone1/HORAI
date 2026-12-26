//! A session owns one synchronous transport. The caller drives polling.
use serde::{Deserialize, Serialize};
use sf_core::{
    wire::{Codec, Framing},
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Profile {
    Tcp {
        target: SocketAddr,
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
        let transport: Box<dyn Transport> = match self {
            Self::Tcp { target } => Box::new(TcpTransport::open(TcpConfig {
                endpoint: endpoint.clone(),
                mode: TcpMode::Client {
                    addr: target.to_string(),
                },
                framing: Framing::newline_delimited(),
                codec: Codec::Raw,
                connect_timeout_ms: 3000,
            })?),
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
        let payload = match self.transport.capabilities().kind {
            sf_core::TransportKind::Dds => Payload::Structured(
                serde_json::from_str(text).map_err(|e| Error::Codec(e.to_string()))?,
            ),
            sf_core::TransportKind::Tcp if text.contains('\n') => {
                return Err(Error::Codec("TCP: LF".into()))
            }
            _ => Payload::Bytes(text.as_bytes().to_vec()),
        };
        self.transport.send(&self.endpoint, &payload, None)?;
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
                self.history.push_back(Sample {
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
