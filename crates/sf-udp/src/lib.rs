//! UDP adapter: one datagram = one message, optional IPv4 multicast.
//!
//! UDP is connectionless and unreliable. Datagrams are never fragmented or merged by this
//! adapter, so [`Framing`] does not apply; a [`Codec`] still turns bytes into a payload.
//! Loss, duplication and reordering are visible to the caller, not hidden.

use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sf_core::wire::Codec;
use sf_core::{
    Capabilities, Discovery, Error, Event, Message, Payload, QosModel, Result, Status, TimeDomain,
    Transport, TransportKind, TypeModel,
};

/// Largest datagram payload we accept (IPv4 UDP limit).
const MAX_DATAGRAM: usize = 65_507;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpConfig {
    /// Name used as `Message::endpoint` and accepted by `send`.
    pub endpoint: String,
    /// Local `host:port` to receive on (port 0 = ephemeral).
    pub bind: String,
    /// Default destination for `send` when no explicit peer is given.
    #[serde(default)]
    pub target: Option<String>,
    /// IPv4 multicast groups to join (on all interfaces).
    #[serde(default)]
    pub multicast_groups: Vec<Ipv4Addr>,
    #[serde(default = "default_true")]
    pub multicast_loopback: bool,
    pub codec: Codec,
}

fn default_true() -> bool {
    true
}

pub struct UdpTransport {
    caps: Capabilities,
    cfg: UdpConfig,
    socket: UdpSocket,
    rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    local_addr: SocketAddr,
    closed: bool,
}

fn resolve(addr: &str) -> Result<SocketAddr> {
    addr.to_socket_addrs()
        .map_err(|e| Error::Config(format!("cannot resolve '{addr}': {e}")))?
        .next()
        .ok_or_else(|| Error::Config(format!("'{addr}' resolved to no address")))
}

impl UdpTransport {
    pub fn open(cfg: UdpConfig) -> Result<Self> {
        let socket = UdpSocket::bind(resolve(&cfg.bind)?)?;
        for group in &cfg.multicast_groups {
            if !group.is_multicast() {
                return Err(Error::Config(format!("{group} is not a multicast address")));
            }
            socket.join_multicast_v4(group, &Ipv4Addr::UNSPECIFIED)?;
        }
        socket.set_multicast_loop_v4(cfg.multicast_loopback)?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        if let Some(t) = &cfg.target {
            resolve(t)?; // fail early on a bad default target
        }
        let local_addr = socket.local_addr()?;

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let recv_socket = socket.try_clone()?;
        let (stop2, codec, endpoint) = (stop.clone(), cfg.codec, cfg.endpoint.clone());
        let thread = thread::Builder::new()
            .name("sf-udp-recv".into())
            .spawn(move || {
                let mut buf = vec![0u8; MAX_DATAGRAM + 1];
                while !stop2.load(Ordering::Relaxed) {
                    match recv_socket.recv_from(&mut buf) {
                        Ok((n, from)) => {
                            let received_at = SystemTime::now();
                            match codec.decode(buf[..n].to_vec()) {
                                Ok(payload) => {
                                    let _ = tx.send(Event::Message(Message {
                                        endpoint: endpoint.clone(),
                                        payload,
                                        peer: Some(from.to_string()),
                                        received_at,
                                        source_time: None,
                                    }));
                                }
                                Err(e) => {
                                    let _ = tx.send(Event::Status(Status::Warning(format!(
                                        "{from}: {e}"
                                    ))));
                                }
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        // Windows reports ICMP port-unreachable from a previous send as a recv error.
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                        Err(e) => {
                            let _ = tx
                                .send(Event::Status(Status::Warning(format!("recv failed: {e}"))));
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;

        Ok(Self {
            caps: Capabilities {
                kind: TransportKind::Udp,
                discovery: Discovery::AddressOrGroup,
                types: TypeModel::FramedBytes,
                qos: QosModel::SocketOptions,
                time: TimeDomain::None,
                supports_structured_payload: matches!(cfg.codec, Codec::Json),
                supports_multiple_peers: true,
            },
            cfg,
            socket,
            rx,
            stop,
            thread: Some(thread),
            local_addr,
            closed: false,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl Transport for UdpTransport {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn send(&mut self, endpoint: &str, payload: &Payload, to: Option<&str>) -> Result<()> {
        if self.closed {
            return Err(Error::Closed);
        }
        if endpoint != self.cfg.endpoint {
            return Err(Error::UnknownEndpoint(endpoint.to_string()));
        }
        let dest = match (to, self.cfg.target.as_deref()) {
            (Some(t), _) | (None, Some(t)) => resolve(t)?,
            (None, None) => {
                return Err(Error::Config(
                    "no destination: set `target` or pass a peer".into(),
                ))
            }
        };
        let bytes = self.cfg.codec.encode(payload)?;
        if bytes.len() > MAX_DATAGRAM {
            return Err(Error::Codec(format!(
                "datagram of {} bytes exceeds {MAX_DATAGRAM}",
                bytes.len()
            )));
        }
        self.socket.send_to(&bytes, dest)?;
        Ok(())
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        match self.rx.recv_timeout(timeout) {
            Ok(ev) => Ok(Some(ev)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Error::Closed),
        }
    }

    fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        Ok(())
    }
}

impl Drop for UdpTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open(codec: Codec, target: Option<String>) -> UdpTransport {
        UdpTransport::open(UdpConfig {
            endpoint: "dgram".into(),
            bind: "127.0.0.1:0".into(),
            target,
            multicast_groups: vec![],
            multicast_loopback: true,
            codec,
        })
        .unwrap()
    }

    fn next_event(t: &mut UdpTransport) -> Option<Event> {
        for _ in 0..60 {
            if let Some(e) = t.poll(Duration::from_millis(50)).unwrap() {
                return Some(e);
            }
        }
        None
    }

    #[test]
    fn json_datagram_roundtrip_with_peer_address() {
        let mut a = open(Codec::Json, None);
        let mut b = open(Codec::Json, Some(a.local_addr().to_string()));
        b.send("dgram", &Payload::Structured(json!({"seq": 7})), None)
            .unwrap();
        let Some(Event::Message(m)) = next_event(&mut a) else {
            panic!("no message")
        };
        assert_eq!(m.payload, Payload::Structured(json!({"seq": 7})));
        let from = m.peer.unwrap();
        assert_eq!(from, b.local_addr().to_string());

        // Reply to the observed peer without a configured default target.
        a.send(
            "dgram",
            &Payload::Structured(json!({"ack": 7})),
            Some(&from),
        )
        .unwrap();
        let Some(Event::Message(m)) = next_event(&mut b) else {
            panic!("no reply")
        };
        assert_eq!(m.payload, Payload::Structured(json!({"ack": 7})));
    }

    #[test]
    fn datagram_boundaries_are_preserved() {
        let mut a = open(Codec::Raw, None);
        let mut b = open(Codec::Raw, Some(a.local_addr().to_string()));
        for body in [&b"x"[..], b"", b"longer datagram"] {
            b.send("dgram", &Payload::Bytes(body.to_vec()), None)
                .unwrap();
        }
        let mut got = Vec::new();
        while got.len() < 3 {
            let Some(Event::Message(m)) = next_event(&mut a) else {
                break;
            };
            got.push(m.payload);
        }
        // Loopback delivers in order here; on real networks UDP gives no such guarantee.
        assert_eq!(
            got,
            vec![
                Payload::Bytes(b"x".to_vec()),
                Payload::Bytes(vec![]),
                Payload::Bytes(b"longer datagram".to_vec())
            ]
        );
    }

    #[test]
    fn invalid_json_is_a_warning_not_a_crash() {
        let mut a = open(Codec::Json, None);
        let raw = UdpSocket::bind("127.0.0.1:0").unwrap();
        raw.send_to(b"{nope", a.local_addr()).unwrap();
        assert!(matches!(
            next_event(&mut a),
            Some(Event::Status(Status::Warning(_)))
        ));
        raw.send_to(br#"{"fine":true}"#, a.local_addr()).unwrap();
        assert!(matches!(next_event(&mut a), Some(Event::Message(_))));
    }

    #[test]
    fn errors_are_reported() {
        let mut a = open(Codec::Raw, None);
        assert!(matches!(
            a.send("dgram", &Payload::Bytes(vec![1]), None),
            Err(Error::Config(_))
        ));
        assert!(matches!(
            a.send("nope", &Payload::Bytes(vec![1]), Some("127.0.0.1:9")),
            Err(Error::UnknownEndpoint(_))
        ));
        let too_big = Payload::Bytes(vec![0; MAX_DATAGRAM + 1]);
        assert!(matches!(
            a.send("dgram", &too_big, Some("127.0.0.1:9")),
            Err(Error::Codec(_))
        ));
        assert!(UdpTransport::open(UdpConfig {
            endpoint: "e".into(),
            bind: "127.0.0.1:0".into(),
            target: None,
            multicast_groups: vec![Ipv4Addr::new(10, 0, 0, 1)],
            multicast_loopback: true,
            codec: Codec::Raw,
        })
        .is_err());
        a.close().unwrap();
        assert!(matches!(
            a.send("dgram", &Payload::Bytes(vec![]), Some("127.0.0.1:9")),
            Err(Error::Closed)
        ));
    }

    /// Multicast depends on host network setup (interfaces, firewalls); it is reported
    /// separately from the unicast tests and may legitimately be skipped in sandboxes.
    #[test]
    #[ignore = "needs a multicast-capable interface; run with --ignored"]
    fn multicast_loopback() {
        let group = Ipv4Addr::new(239, 255, 42, 99);
        let port = UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg = |bind: &str| UdpConfig {
            endpoint: "dgram".into(),
            bind: bind.into(),
            target: Some(format!("{group}:{port}")),
            multicast_groups: vec![group],
            multicast_loopback: true,
            codec: Codec::Raw,
        };
        let mut rx = UdpTransport::open(cfg(&format!("0.0.0.0:{port}"))).unwrap();
        let mut tx = UdpTransport::open(cfg("0.0.0.0:0")).unwrap();
        tx.send("dgram", &Payload::Bytes(b"mc".to_vec()), None)
            .unwrap();
        let Some(Event::Message(m)) = next_event(&mut rx) else {
            panic!("no multicast message")
        };
        assert_eq!(m.payload, Payload::Bytes(b"mc".to_vec()));
    }
}
