//! UDP adapter: one datagram = one message, to one receiver, by IPv4 broadcast or multicast.
//!
//! UDP is connectionless and unreliable. Datagrams are never fragmented or merged by this
//! adapter, so [`Framing`] does not apply; a [`Codec`] still turns bytes into a payload.
//! Loss, duplication and reordering are visible to the caller, not hidden.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sf_core::events::{self, EventSender};
use sf_core::wire::Codec;
use sf_core::{
    Capabilities, Discovery, Error, Event, Message, Payload, QosModel, Result, Status, TimeDomain,
    Transport, TransportKind, TypeModel, Waker,
};
use socket2::{Domain, Protocol, Socket, Type};

/// Largest datagram payload we accept (IPv4 UDP limit).
const MAX_DATAGRAM: usize = 65_507;
/// Datagrams arriving faster than the session reads them wait in the system's buffer; the
/// default (64 KiB on Windows) overflows within milliseconds at high rates.
const RECEIVE_BUFFER: usize = 4 << 20;
const SEND_BUFFER: usize = 1 << 20;
/// Pause between two looks at a shared port on Windows.
const IDLE: Duration = Duration::from_millis(2);
/// How long `close` keeps trying to wake the receive thread.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpConfig {
    /// Name used as `Message::endpoint` and accepted by `send`.
    pub endpoint: String,
    /// Local `host:port` to receive on (port 0 = ephemeral).
    pub bind: String,
    /// Default destination for `send` when no explicit peer is given.
    #[serde(default)]
    pub target: Option<String>,
    /// IPv4 multicast groups to join.
    #[serde(default)]
    pub multicast_groups: Vec<Ipv4Addr>,
    /// Address of the network adapter that multicast is received on and sent through. Without
    /// one, the adapter `bind` names, else the choice of the system.
    #[serde(default)]
    pub interface: Option<Ipv4Addr>,
    /// Allows broadcast destinations: `255.255.255.255` and those of a subnet.
    #[serde(default)]
    pub broadcast: bool,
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
    /// `None` once closed, so that `close` really frees the port.
    socket: Option<UdpSocket>,
    rx: Receiver<Event>,
    tx: EventSender,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    local_addr: SocketAddr,
    /// Another socket may have the same port.
    shared: bool,
}

fn resolve(addr: &str) -> Result<SocketAddr> {
    let addrs: Vec<SocketAddr> = addr
        .to_socket_addrs()
        .map_err(|e| Error::Config(format!("cannot resolve '{addr}': {e}")))?
        .collect();
    addrs
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .or_else(|| addrs.first().copied())
        .ok_or_else(|| Error::Config(format!("'{addr}' resolved to no address")))
}

/// Several receivers of the same broadcast or group on one computer use the same port, so the
/// port is shared in these cases. It stays exclusive for a session with one peer.
fn bind(address: SocketAddr, shared: bool, broadcast: bool) -> Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    let _ = socket.set_recv_buffer_size(RECEIVE_BUFFER);
    let _ = socket.set_send_buffer_size(SEND_BUFFER);
    if shared {
        socket.set_reuse_address(true)?;
        // Linux shares the port without this, and would hand each datagram to one socket with it.
        #[cfg(all(unix, not(target_os = "linux")))]
        socket.set_reuse_port(true)?;
    }
    socket.set_broadcast(broadcast)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

/// Where to bind to receive the broadcasts of `address`, the network of an adapter. Windows
/// delivers them to its own address; other systems only to the broadcast address itself.
pub fn broadcast_receiver(adapter: Ipv4Addr, address: Ipv4Addr, port: u16) -> SocketAddr {
    let ip = if cfg!(windows) { adapter } else { address };
    (ip, port).into()
}

impl UdpTransport {
    pub fn open(cfg: UdpConfig) -> Result<Self> {
        let address = resolve(&cfg.bind)?;
        let shared = cfg.broadcast || !cfg.multicast_groups.is_empty();
        let socket = bind(address, shared, cfg.broadcast)?;
        let adapter = cfg.interface.or(match address.ip() {
            IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_multicast() => Some(ip),
            _ => None,
        });
        for group in &cfg.multicast_groups {
            if !group.is_multicast() {
                return Err(Error::Config(format!("{group} is not a multicast address")));
            }
            socket.join_multicast_v4(group, &adapter.unwrap_or(Ipv4Addr::UNSPECIFIED))?;
        }
        if let Some(adapter) = adapter.filter(|_| address.is_ipv4()) {
            let set = socket2::SockRef::from(&socket).set_multicast_if_v4(&adapter);
            // It matters only where multicast is used, and then it has to be right: another
            // adapter would send to another network.
            if cfg.interface.is_some() || !cfg.multicast_groups.is_empty() {
                set?;
            }
        }
        socket.set_multicast_loop_v4(cfg.multicast_loopback)?;
        // Never on Windows: an expiring receive there can discard a datagram arriving at that
        // moment. The thread blocks instead and `close` wakes it with a datagram. Elsewhere the
        // timeout is lossless and covers sockets a datagram cannot reach (bound to a group).
        #[cfg(not(windows))]
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        // A wake-up datagram to a shared port may reach the other socket, so that one is asked
        // again and again instead. This loses nothing either.
        let polled = cfg!(windows) && shared;
        socket.set_nonblocking(polled)?;
        if let Some(t) = &cfg.target {
            resolve(t)?; // fail early on a bad default target
        }
        let local_addr = socket.local_addr()?;

        let (tx, rx) = events::channel();
        let events = tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let recv_socket = socket.try_clone()?;
        let (stop2, codec, endpoint) = (stop.clone(), cfg.codec, cfg.endpoint.clone());
        let thread = thread::Builder::new()
            .name("sf-udp-recv".into())
            .spawn(move || {
                let mut buf = vec![0u8; MAX_DATAGRAM + 1];
                loop {
                    let received = recv_socket.recv_from(&mut buf);
                    // Checked after the receive so the wake-up datagram is not reported.
                    if stop2.load(Ordering::Acquire) {
                        break;
                    }
                    match received {
                        Ok((n, from)) => {
                            let received_at = SystemTime::now();
                            match codec.decode(buf[..n].to_vec()) {
                                Ok(payload) => {
                                    events.send_lossy(Event::Message(Message {
                                        endpoint: endpoint.clone(),
                                        payload,
                                        peer: Some(from.to_string()),
                                        received_at,
                                        source_time: None,
                                        sample: None,
                                    }));
                                }
                                Err(e) => {
                                    events.send_lossy(Event::Status(Status::Warning(format!(
                                        "{from}: {e}"
                                    ))));
                                }
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            if polled {
                                thread::sleep(IDLE);
                            }
                        }
                        // Windows reports ICMP port-unreachable from a previous send as a recv error.
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                        Err(e) => {
                            events.send_lossy(Event::Status(Status::Warning(format!(
                                "recv failed: {e}"
                            ))));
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
            socket: Some(socket),
            rx,
            tx,
            stop,
            thread: Some(thread),
            local_addr,
            shared,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Datagrams dropped because the session fell behind (not those the system dropped).
    pub fn dropped(&self) -> u64 {
        self.tx.dropped()
    }
}

impl Transport for UdpTransport {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn send(&mut self, endpoint: &str, payload: &Payload, to: Option<&str>) -> Result<()> {
        let socket = self.socket.as_ref().ok_or(Error::Closed)?;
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
        loop {
            match socket.send_to(&bytes, dest) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(IDLE),
                Err(e)
                    if e.kind() == std::io::ErrorKind::PermissionDenied && !self.cfg.broadcast =>
                {
                    return Err(Error::Config(format!(
                        "{dest} is a broadcast address; open the session with broadcast on"
                    )))
                }
                sent => return Ok(sent.map(drop)?),
            }
        }
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        match self.rx.recv_timeout(timeout) {
            Ok(ev) => Ok(Some(ev)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Error::Closed),
        }
    }

    fn waker(&self) -> Option<Waker> {
        let tx = self.tx.clone();
        Some(std::sync::Arc::new(move || tx.wake()))
    }

    fn close(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        self.socket = None;
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                // Do not hang the caller; the thread still ends with the next datagram.
                return Err(Error::Backend(format!(
                    "receive thread of {} did not stop",
                    self.local_addr
                )));
            }
            // Repeated because delivery is not guaranteed. A shared port ends by itself.
            if !self.shared {
                wake(self.local_addr);
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = thread.join();
        Ok(())
    }
}

/// Ends a blocking receive on `local` by sending it an empty datagram.
fn wake(mut local: SocketAddr) {
    let any: IpAddr = if local.is_ipv4() {
        Ipv4Addr::UNSPECIFIED.into()
    } else {
        Ipv6Addr::UNSPECIFIED.into()
    };
    if local.ip().is_unspecified() {
        local.set_ip(if local.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    let _ = UdpSocket::bind((any, 0)).and_then(|socket| socket.send_to(&[], local));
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
            interface: None,
            broadcast: false,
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
            interface: None,
            broadcast: false,
            codec: Codec::Raw,
        })
        .is_err());
        a.close().unwrap();
        assert!(matches!(
            a.send("dgram", &Payload::Bytes(vec![]), Some("127.0.0.1:9")),
            Err(Error::Closed)
        ));
    }

    fn receive(t: &mut UdpTransport) -> Message {
        match next_event(t) {
            Some(Event::Message(message)) => message,
            other => panic!("no message: {other:?}"),
        }
    }

    /// A free port; the socket that found it is gone when the caller uses it.
    fn free_port() -> u16 {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    fn shared(bind: SocketAddr, target: &str, groups: Vec<Ipv4Addr>) -> UdpTransport {
        UdpTransport::open(UdpConfig {
            endpoint: "dgram".into(),
            bind: bind.to_string(),
            target: Some(target.into()),
            broadcast: groups.is_empty(),
            multicast_groups: groups,
            multicast_loopback: true,
            interface: Some(Ipv4Addr::LOCALHOST),
            codec: Codec::Raw,
        })
        .unwrap()
    }

    /// Everything stays on the loopback adapter.
    #[test]
    fn a_broadcast_reaches_every_receiver_of_the_port() {
        let port = free_port();
        let everyone = Ipv4Addr::new(127, 255, 255, 255);
        let target = format!("{everyone}:{port}");
        let at = broadcast_receiver(Ipv4Addr::LOCALHOST, everyone, port);
        let mut receivers = [shared(at, &target, vec![]), shared(at, &target, vec![])];
        let mut sender = shared("127.0.0.1:0".parse().unwrap(), &target, vec![]);
        sender
            .send("dgram", &Payload::Bytes(b"all".to_vec()), None)
            .unwrap();
        for receiver in &mut receivers {
            let message = receive(receiver);
            assert_eq!(message.payload, Payload::Bytes(b"all".to_vec()));
            assert_eq!(message.peer, Some(sender.local_addr().to_string()));
        }
        // Closing one leaves the other alone, without a stray datagram.
        let [mut first, mut second] = receivers;
        first.close().unwrap();
        sender
            .send("dgram", &Payload::Bytes(b"more".to_vec()), None)
            .unwrap();
        let message = receive(&mut second);
        assert_eq!(message.payload, Payload::Bytes(b"more".to_vec()));
    }

    #[test]
    fn a_broadcast_has_to_be_allowed() {
        let mut t = open(Codec::Raw, None);
        let sent = t.send("dgram", &Payload::Bytes(vec![1]), Some("255.255.255.255:9"));
        assert!(
            matches!(&sent, Err(Error::Config(why)) if why.contains("broadcast")),
            "{sent:?}"
        );
    }

    #[test]
    fn a_group_reaches_every_member_on_the_chosen_adapter() {
        let port = free_port();
        let group = Ipv4Addr::new(239, 255, 42, 99);
        let target = format!("{group}:{port}");
        let at = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
        let mut members = [
            shared(at, &target, vec![group]),
            shared(at, &target, vec![group]),
        ];
        let mut sender = shared("127.0.0.1:0".parse().unwrap(), &target, vec![group]);
        sender
            .send("dgram", &Payload::Bytes(b"mc".to_vec()), None)
            .unwrap();
        for member in &mut members {
            let message = receive(member);
            assert_eq!(message.payload, Payload::Bytes(b"mc".to_vec()));
            // The loopback adapter sent it, not one with a network.
            assert_eq!(message.peer, Some(sender.local_addr().to_string()));
        }
    }

    fn loopback(bind: &str) -> UdpTransport {
        UdpTransport::open(UdpConfig {
            endpoint: "dgram".into(),
            bind: bind.into(),
            target: None,
            multicast_groups: vec![],
            multicast_loopback: true,
            interface: None,
            broadcast: false,
            codec: Codec::Raw,
        })
        .unwrap()
    }

    fn count_messages(t: &mut UdpTransport, expected: usize) -> usize {
        let mut got = 0;
        while got < expected {
            match t.poll(Duration::from_secs(2)).unwrap() {
                Some(Event::Message(_)) => got += 1,
                Some(other) => panic!("{other:?}"),
                None => break,
            }
        }
        got
    }

    /// Windows can lose a datagram that arrives just as a timed receive expires. Spraying many
    /// idle sockets while the gap sweeps over the old 50 ms timeout (62.5 ms in clock ticks) hits
    /// that instant: with the timeout in place each run lost several of these 8,000 datagrams.
    #[test]
    fn datagrams_after_idle_gaps_are_never_lost() {
        const ROUNDS: u64 = 40;
        let mut receivers: Vec<_> = (0..200).map(|_| loopback("127.0.0.1:0")).collect();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut next = Instant::now();
        for round in 0..ROUNDS {
            for receiver in &receivers {
                sender.send_to(b"x", receiver.local_addr()).unwrap();
            }
            next += Duration::from_micros(50_000 + (round * 379) % 16_000);
            // Sleeping up to the deadline would align every send with the clock tick.
            while Instant::now() < next {
                if next - Instant::now() > Duration::from_millis(20) {
                    thread::sleep(Duration::from_millis(1));
                } else {
                    std::hint::spin_loop();
                }
            }
        }
        let got: Vec<_> = receivers
            .iter_mut()
            .map(|r| count_messages(r, ROUNDS as usize))
            .collect();
        assert_eq!(got.iter().sum::<usize>(), 200 * ROUNDS as usize);
    }

    /// Windows of 32 keep the OS receive buffer from overflowing, which would be a real loss.
    #[test]
    fn rapid_datagrams_arrive_complete_and_in_order() {
        let mut receiver = loopback("127.0.0.1:0");
        let mut sender = loopback("127.0.0.1:0");
        let to = receiver.local_addr().to_string();
        for window in 0..625u32 {
            let numbers = window * 32..(window + 1) * 32;
            for n in numbers.clone() {
                let payload = Payload::Bytes(n.to_be_bytes().to_vec());
                sender.send("dgram", &payload, Some(&to)).unwrap();
            }
            for n in numbers {
                match receiver.poll(Duration::from_secs(2)).unwrap() {
                    Some(Event::Message(m)) => {
                        assert_eq!(m.payload, Payload::Bytes(n.to_be_bytes().to_vec()));
                    }
                    other => panic!("datagram {n}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn close_wakes_an_idle_receiver_and_frees_the_port() {
        let start = Instant::now();
        for bind in ["127.0.0.1:0", "0.0.0.0:0"] {
            for round in 0..20 {
                let mut t = loopback(bind);
                let address = t.local_addr();
                if round % 2 == 0 {
                    // Let the receiver block first; odd rounds close while it is starting.
                    thread::sleep(Duration::from_millis(20));
                }
                t.close().unwrap();
                t.close().unwrap();
                assert!(matches!(
                    t.send("dgram", &Payload::Bytes(vec![1]), Some("127.0.0.1:9")),
                    Err(Error::Closed)
                ));
                // The old transport is still alive here: close alone must free the port.
                let mut again = loopback(&address.to_string());
                assert_eq!(again.local_addr(), address);
                let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
                peer.send_to(b"hi", ("127.0.0.1", address.port())).unwrap();
                assert_eq!(count_messages(&mut again, 1), 1);
            }
        }
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn empty_datagrams_from_peers_are_still_delivered() {
        let mut receiver = loopback("127.0.0.1:0");
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.send_to(b"", receiver.local_addr()).unwrap();
        assert_eq!(count_messages(&mut receiver, 1), 1);
    }
}
