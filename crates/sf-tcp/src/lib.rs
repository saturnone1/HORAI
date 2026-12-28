//! TCP adapter: client or server, user-defined framing + codec.
//!
//! TCP gives an ordered byte stream and nothing else: no discovery, no types, no QoS.
//! Message boundaries and structure therefore come entirely from [`Framing`] and [`Codec`].

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sf_core::events::{self, EventSender};
use sf_core::wire::{Codec, Deframer, Framing};
use sf_core::{
    Capabilities, Discovery, Error, Event, Message, Payload, QosModel, Result, Status, TimeDomain,
    Transport, TransportKind, TypeModel, Waker,
};
use socket2::{Domain, Protocol, Socket, Type};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TcpMode {
    /// Connect to `addr` (host:port), optionally binding a local interface (`ip:port`).
    Client {
        addr: String,
        #[serde(default)]
        bind: Option<String>,
    },
    /// Listen on `bind` (host:port; port 0 picks a free port) and accept many clients.
    Server { bind: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TcpConfig {
    /// Name used as `Message::endpoint` and accepted by `send`.
    pub endpoint: String,
    #[serde(flatten)]
    pub mode: TcpMode,
    pub framing: Framing,
    pub codec: Codec,
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
}

fn default_connect_timeout_ms() -> u64 {
    3000
}

/// A peer that takes nothing for this long is dropped. Otherwise one that stopped reading would
/// hold up all others, and `close`, forever.
const WRITE_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 1000 } else { 5000 });

/// Large enough for bursts that the session has not drained yet.
const SOCKET_BUFFER: usize = 1 << 20;
/// One read; large reads keep the system call count down at high rates.
const READ_BUFFER: usize = 64 * 1024;

type Peers = Arc<Mutex<HashMap<String, TcpStream>>>;

/// A thread that panicked cannot leave these maps half updated, so a poisoned lock is usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Roomy buffers and no Nagle delay: a tester should not add latency or drop bursts itself.
/// Failures are ignored; the system defaults still work.
fn tune(socket: &socket2::Socket) {
    let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
    let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
    let _ = socket.set_tcp_nodelay(true);
}

pub struct TcpTransport {
    caps: Capabilities,
    cfg: TcpConfig,
    peers: Peers,
    rx: Receiver<Event>,
    tx: EventSender,
    stop: Arc<AtomicBool>,
    threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
    local_addr: Option<SocketAddr>,
    closed: bool,
}

struct Shared {
    cfg: TcpConfig,
    peers: Peers,
    tx: EventSender,
    stop: Arc<AtomicBool>,
    threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Shared {
    /// Waits while the session is behind, so the peer is slowed down instead of memory growing.
    fn emit(&self, event: Event) {
        self.tx.send_waiting(event, &self.stop);
    }
}

impl TcpTransport {
    pub fn open(cfg: TcpConfig) -> Result<Self> {
        cfg.framing.validate()?;
        let (tx, rx) = events::channel();
        let peers: Peers = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let threads = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::new(Shared {
            cfg: cfg.clone(),
            peers: peers.clone(),
            tx: tx.clone(),
            stop: stop.clone(),
            threads: threads.clone(),
        });

        let local_addr: Option<SocketAddr>;
        match &cfg.mode {
            TcpMode::Client { addr, bind } => {
                let sock = resolve(addr)?;
                let timeout = Duration::from_millis(cfg.connect_timeout_ms);
                // Set before connecting, so the window the peer sees is the large one.
                let raw =
                    Socket::new(Domain::for_address(sock), Type::STREAM, Some(Protocol::TCP))?;
                tune(&raw);
                if let Some(bind_addr) = bind {
                    raw.bind(&resolve(bind_addr)?.into())?;
                }
                raw.connect_timeout(&sock.into(), timeout)?;
                let stream = TcpStream::from(raw);
                local_addr = stream.local_addr().ok();
                spawn_reader(&shared, stream)?;
            }
            TcpMode::Server { bind } => {
                let listener = TcpListener::bind(resolve(bind)?)?;
                tune(&socket2::SockRef::from(&listener));
                listener.set_nonblocking(true)?;
                local_addr = listener.local_addr().ok();
                let sh = shared.clone();
                let handle =
                    thread::Builder::new()
                        .name("sf-tcp-accept".into())
                        .spawn(move || {
                            while !sh.stop.load(Ordering::Relaxed) {
                                match listener.accept() {
                                    Ok((stream, _)) => {
                                        let _ = spawn_reader(&sh, stream);
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                        thread::sleep(Duration::from_millis(10));
                                    }
                                    Err(e) => {
                                        sh.emit(Event::Status(Status::Warning(format!(
                                            "accept failed: {e}"
                                        ))));
                                        thread::sleep(Duration::from_millis(100));
                                    }
                                }
                            }
                        })?;
                lock(&threads).push(handle);
            }
        }

        let multi = matches!(cfg.mode, TcpMode::Server { .. });
        Ok(Self {
            caps: Capabilities {
                kind: TransportKind::Tcp,
                discovery: Discovery::ExplicitAddress,
                types: TypeModel::FramedBytes,
                qos: QosModel::SocketOptions,
                time: TimeDomain::None,
                supports_structured_payload: matches!(cfg.codec, Codec::Json),
                supports_multiple_peers: multi,
            },
            cfg,
            peers,
            rx,
            tx,
            stop,
            threads,
            local_addr,
            closed: false,
        })
    }

    /// Bound address (server) or local address (client). Useful with port 0.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
    }

    /// Currently connected peer names (`ip:port`).
    pub fn peers(&self) -> Vec<String> {
        let mut v: Vec<String> = lock(&self.peers).keys().cloned().collect();
        v.sort();
        v
    }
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

fn spawn_reader(sh: &Arc<Shared>, stream: TcpStream) -> Result<()> {
    let peer = stream.peer_addr()?.to_string();
    // On Windows an accepted socket inherits this from the listener. The timeouts below would
    // have no effect: reads would spin and writes fail as soon as a buffer is full.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    tune(&socket2::SockRef::from(&stream));
    lock(&sh.peers).insert(peer.clone(), stream.try_clone()?);
    sh.emit(Event::Status(Status::Connected { peer: peer.clone() }));

    let sh2 = sh.clone();
    let handle = thread::Builder::new()
        .name(format!("sf-tcp-{peer}"))
        .spawn(move || {
            let mut stream = stream;
            let mut deframer = match Deframer::new(sh2.cfg.framing.clone()) {
                Ok(d) => d,
                Err(_) => return,
            };
            let mut buf = vec![0u8; READ_BUFFER];
            'outer: while !sh2.stop.load(Ordering::Relaxed) {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        deframer.push(&buf[..n]);
                        loop {
                            match deframer.next_frame() {
                                Ok(Some(frame)) => match sh2.cfg.codec.decode(frame) {
                                    Ok(payload) => {
                                        sh2.emit(Event::Message(Message {
                                            endpoint: sh2.cfg.endpoint.clone(),
                                            payload,
                                            peer: Some(peer.clone()),
                                            received_at: SystemTime::now(),
                                            source_time: None,
                                            sample: None,
                                        }));
                                    }
                                    // A bad message does not kill the connection; framing is still intact.
                                    Err(e) => {
                                        sh2.emit(Event::Status(Status::Warning(format!(
                                            "{peer}: {e}"
                                        ))));
                                    }
                                },
                                Ok(None) => break,
                                // Framing violated: stream sync is lost, drop this peer.
                                Err(e) => {
                                    sh2.emit(Event::Status(Status::Warning(format!(
                                        "{peer}: {e}; closing"
                                    ))));
                                    break 'outer;
                                }
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
            lock(&sh2.peers).remove(&peer);
            sh2.emit(Event::Status(Status::Disconnected { peer }));
        })?;
    let mut threads = lock(&sh.threads);
    // Threads of clients that left are done; keeping their handles would grow without end.
    threads.retain(|handle| !handle.is_finished());
    threads.push(handle);
    Ok(())
}

impl Transport for TcpTransport {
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
        let wire = self.cfg.framing.encode(&self.cfg.codec.encode(payload)?)?;
        // The lock is held only to pick the streams. Writing can take seconds when a peer has
        // stopped reading, and readers and `peers()` must not wait for that.
        let mut targets: Vec<(String, TcpStream)> = {
            let peers = lock(&self.peers);
            match to {
                Some(p) => {
                    let stream = peers
                        .get(p)
                        .ok_or_else(|| Error::Backend(format!("no such peer {p}")))?;
                    vec![(p.to_owned(), stream.try_clone()?)]
                }
                None => peers
                    .iter()
                    .filter_map(|(name, s)| Some((name.clone(), s.try_clone().ok()?)))
                    .collect(),
            }
        };
        if targets.is_empty() {
            return Err(Error::Backend("no connected peer".into()));
        }
        let mut sent = false;
        let mut failure = None;
        for (_, stream) in &mut targets {
            match stream.write_all(&wire) {
                Ok(()) => sent = true,
                Err(e) => {
                    // Part of the message may be out, so the stream is of no use any more. The
                    // reader notices and reports the peer as disconnected.
                    let _ = stream.shutdown(Shutdown::Both);
                    failure = Some(e);
                }
            }
        }
        match failure {
            Some(e) if !sent => Err(e.into()),
            _ => Ok(()),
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
        Some(Arc::new(move || tx.wake()))
    }

    fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.stop.store(true, Ordering::Relaxed);
        for s in lock(&self.peers).values() {
            let _ = s.shutdown(Shutdown::Both);
        }
        let handles: Vec<_> = lock(&self.threads).drain(..).collect();
        for h in handles {
            let _ = h.join();
        }
        Ok(())
    }
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sf_core::wire::Endian;

    fn server(framing: Framing, codec: Codec) -> TcpTransport {
        TcpTransport::open(TcpConfig {
            endpoint: "link".into(),
            mode: TcpMode::Server {
                bind: "127.0.0.1:0".into(),
            },
            framing,
            codec,
            connect_timeout_ms: 1000,
        })
        .unwrap()
    }

    fn client(addr: SocketAddr, framing: Framing, codec: Codec) -> TcpTransport {
        TcpTransport::open(TcpConfig {
            endpoint: "link".into(),
            mode: TcpMode::Client {
                addr: addr.to_string(),
                bind: None,
            },
            framing,
            codec,
            connect_timeout_ms: 1000,
        })
        .unwrap()
    }

    /// Poll until a message arrives (skipping status events) or ~3s pass.
    fn next_message(t: &mut TcpTransport) -> Message {
        for _ in 0..60 {
            if let Some(Event::Message(m)) = t.poll(Duration::from_millis(50)).unwrap() {
                return m;
            }
        }
        panic!("no message within timeout");
    }

    fn wait_peers(t: &TcpTransport, n: usize) {
        for _ in 0..100 {
            if t.peers().len() == n {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("expected {n} peers, have {:?}", t.peers());
    }

    #[test]
    fn json_over_length_prefix_both_directions() {
        let f = Framing::LengthPrefixed {
            width: 4,
            endian: Endian::Big,
            max_len: 65536,
        };
        let mut s = server(f.clone(), Codec::Json);
        let mut c = client(s.local_addr().unwrap(), f, Codec::Json);
        wait_peers(&s, 1);

        c.send(
            "link",
            &Payload::Structured(json!({"hello": "server", "n": 1})),
            None,
        )
        .unwrap();
        let m = next_message(&mut s);
        assert_eq!(
            m.payload,
            Payload::Structured(json!({"hello": "server", "n": 1}))
        );
        let peer = m.peer.expect("server sees the client address");

        s.send(
            "link",
            &Payload::Structured(json!({"reply": true})),
            Some(&peer),
        )
        .unwrap();
        assert_eq!(
            next_message(&mut c).payload,
            Payload::Structured(json!({"reply": true}))
        );
    }

    #[test]
    fn server_broadcasts_to_all_clients_and_reports_disconnect() {
        let f = Framing::newline_delimited();
        let mut s = server(f.clone(), Codec::Raw);
        let addr = s.local_addr().unwrap();
        let mut c1 = client(addr, f.clone(), Codec::Raw);
        let mut c2 = client(addr, f.clone(), Codec::Raw);
        wait_peers(&s, 2);

        s.send("link", &Payload::Bytes(b"ping".to_vec()), None)
            .unwrap();
        assert_eq!(
            next_message(&mut c1).payload,
            Payload::Bytes(b"ping".to_vec())
        );
        assert_eq!(
            next_message(&mut c2).payload,
            Payload::Bytes(b"ping".to_vec())
        );

        c1.close().unwrap();
        let mut saw_disconnect = false;
        for _ in 0..60 {
            if let Some(Event::Status(Status::Disconnected { .. })) =
                s.poll(Duration::from_millis(50)).unwrap()
            {
                saw_disconnect = true;
                break;
            }
        }
        assert!(saw_disconnect);
        wait_peers(&s, 1);
    }

    #[test]
    fn coalesced_and_split_frames_are_reassembled() {
        use std::io::Write as _;
        let f = Framing::newline_delimited();
        let mut s = server(f, Codec::Raw);
        let mut raw = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        raw.write_all(b"one\ntwo\nthr").unwrap();
        raw.flush().unwrap();
        assert_eq!(
            next_message(&mut s).payload,
            Payload::Bytes(b"one".to_vec())
        );
        assert_eq!(
            next_message(&mut s).payload,
            Payload::Bytes(b"two".to_vec())
        );
        raw.write_all(b"ee\n").unwrap();
        assert_eq!(
            next_message(&mut s).payload,
            Payload::Bytes(b"three".to_vec())
        );
    }

    #[test]
    fn bad_json_warns_but_keeps_connection() {
        use std::io::Write as _;
        let mut s = server(Framing::newline_delimited(), Codec::Json);
        let mut raw = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        raw.write_all(b"not json\n{\"ok\":1}\n").unwrap();
        let mut warned = false;
        let mut got = None;
        for _ in 0..60 {
            match s.poll(Duration::from_millis(50)).unwrap() {
                Some(Event::Status(Status::Warning(_))) => warned = true,
                Some(Event::Message(m)) => {
                    got = Some(m);
                    break;
                }
                _ => {}
            }
        }
        assert!(warned);
        assert_eq!(got.unwrap().payload, Payload::Structured(json!({"ok": 1})));
    }

    #[test]
    fn oversize_frame_drops_the_peer() {
        use std::io::Write as _;
        let f = Framing::LengthPrefixed {
            width: 4,
            endian: Endian::Big,
            max_len: 16,
        };
        let mut s = server(f, Codec::Raw);
        let mut raw = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        wait_peers(&s, 1);
        raw.write_all(&1_000_000u32.to_be_bytes()).unwrap();
        wait_peers(&s, 0);
        // The listener itself survives.
        let _again = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        wait_peers(&s, 1);
        s.close().unwrap();
    }

    #[test]
    fn errors_are_reported() {
        let f = Framing::newline_delimited();
        let mut s = server(f.clone(), Codec::Raw);
        assert!(
            s.send("link", &Payload::Bytes(b"x".to_vec()), None)
                .is_err(),
            "no peers yet"
        );
        assert!(matches!(
            s.send("other", &Payload::Bytes(vec![]), None),
            Err(Error::UnknownEndpoint(_))
        ));
        assert!(TcpTransport::open(TcpConfig {
            endpoint: "x".into(),
            mode: TcpMode::Client {
                addr: "127.0.0.1:1".into(),
                bind: None,
            },
            framing: f,
            codec: Codec::Raw,
            connect_timeout_ms: 500,
        })
        .is_err());
        s.close().unwrap();
        assert!(matches!(
            s.send("link", &Payload::Bytes(vec![]), None),
            Err(Error::Closed)
        ));
    }

    #[test]
    fn config_roundtrips_through_json() {
        let c: TcpConfig = serde_json::from_value(json!({
            "endpoint": "e", "mode": "client", "addr": "127.0.0.1:9",
            "framing": {"kind": "length_prefixed", "width": 2, "endian": "big", "max_len": 100},
            "codec": "json"
        }))
        .unwrap();
        assert_eq!(c.connect_timeout_ms, 3000);
        assert!(matches!(c.mode, TcpMode::Client { .. }));
    }

    #[test]
    fn a_client_that_reads_late_is_not_dropped() {
        let mut s = server(Framing::newline_delimited(), Codec::Raw);
        let mut late = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        while s.peers().is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            std::io::copy(&mut late, &mut std::io::sink()).unwrap()
        });
        const SIZE: usize = 1 << 19;
        // More than the buffers of a connection hold.
        for _ in 0..40 {
            s.send("link", &Payload::Bytes(vec![b'x'; SIZE]), None)
                .unwrap();
        }
        s.close().unwrap();
        assert_eq!(reader.join().unwrap(), 40 * (SIZE as u64 + 1));
    }

    #[test]
    fn a_client_that_stops_reading_does_not_hold_up_the_others() {
        let framing = Framing::newline_delimited();
        let mut s = server(framing, Codec::Raw);
        let addr = s.local_addr().unwrap();
        let stuck = TcpStream::connect(addr).unwrap();
        let mut good = TcpStream::connect(addr).unwrap();
        while s.peers().len() < 2 {
            thread::sleep(Duration::from_millis(5));
        }
        let reader = thread::spawn(move || std::io::copy(&mut good, &mut std::io::sink()).unwrap());
        let message = Payload::Bytes(vec![b'x'; 1 << 19]);
        // More than the buffers of a connection hold.
        for _ in 0..200 {
            s.send("link", &message, None).unwrap();
            if s.peers().len() == 1 {
                break;
            }
        }
        assert_eq!(s.peers().len(), 1);
        s.send("link", &message, None).unwrap();
        s.close().unwrap();
        assert!(reader.join().unwrap() > 1 << 20);
        drop(stuck);
    }

    #[test]
    fn handles_of_clients_that_left_are_not_kept() {
        let f = Framing::newline_delimited();
        let s = server(f.clone(), Codec::Raw);
        for _ in 0..12 {
            let c = client(s.local_addr().unwrap(), f.clone(), Codec::Raw);
            wait_peers(&s, 1);
            drop(c);
            wait_peers(&s, 0);
        }
        let c = client(s.local_addr().unwrap(), f, Codec::Raw);
        wait_peers(&s, 1);
        // Only the accept thread and the live client remain; finished ones were let go.
        assert!(
            lock(&s.threads).len() <= 4,
            "{} handles",
            lock(&s.threads).len()
        );
        drop(c);
    }

    #[test]
    fn a_slow_writer_does_not_block_the_peer_list() {
        let f = Framing::newline_delimited();
        let mut s = server(f.clone(), Codec::Raw);
        // A raw client that never reads, then enough data to fill every buffer.
        let idle = TcpStream::connect(s.local_addr().unwrap()).unwrap();
        wait_peers(&s, 1);
        let peers = s.peers.clone();
        let sender = thread::spawn(move || {
            let big = Payload::Bytes(vec![b'x'; 900_000]);
            for _ in 0..60 {
                if s.send("link", &big, None).is_err() {
                    break;
                }
            }
            s
        });
        thread::sleep(Duration::from_millis(500));
        // While the writer is stuck the peer list must still be readable.
        let started = std::time::Instant::now();
        let n = lock(&peers).len();
        assert_eq!(n, 1);
        assert!(started.elapsed() < Duration::from_millis(200));
        drop(idle);
        let _ = sender.join();
    }
}
