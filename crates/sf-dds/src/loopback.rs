//! Configurable UDPv4 RTPS transport for `dust_dds`.
//!
//! Handles both:
//! * Loopback-only mode (`local_only = true`): binds, joins and sends strictly on `127.0.0.1`
//!   so samples and local tests never leak to a physical network.
//! * Multi-environment network mode (`DdsNetworkConfig`): supports binding a specific NIC IP,
//!   advertising an external/NAT/Pod IP (Docker bridge & Kubernetes), disabling multicast when
//!   unavailable (Kubernetes CNI / cloud VPCs), and discovering peers via unicast `host:port`
//!   or Kubernetes Headless Service DNS.
//!
//! The structure follows `rtps_udp_transport` of `dust_dds` 0.13 (Apache-2.0), whose protocol
//! code it uses. Unlike that one it ends its thread and frees its sockets with the participant.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_lock::Mutex;
use dust_dds::configuration::DustDdsConfigurationBuilder;
use dust_dds::dds_async::domain_participant_factory::DomainParticipantFactoryAsync;
use dust_dds::domain::domain_participant::DomainParticipant;
use dust_dds::domain::domain_participant_factory::DomainParticipantFactory;
use dust_dds::infrastructure::qos::QosKind;
use dust_dds::infrastructure::status::NO_STATUS;
use dust_dds::listener::NO_LISTENER;
use dust_dds::rtps::message_sender::{Clock, WriteMessage};
use dust_dds::rtps::stateful_reader::RtpsStatefulReader;
use dust_dds::rtps::stateful_writer::RtpsStatefulWriter;
use dust_dds::rtps::stateless_reader::RtpsStatelessReader;
use dust_dds::rtps::stateless_writer::RtpsStatelessWriter;
use dust_dds::rtps::types::{PROTOCOLVERSION, VENDOR_ID_S2E};
use dust_dds::std_runtime::executor::{block_on, Executor};
use dust_dds::std_runtime::timer::TimerDriver;
use dust_dds::std_runtime::StdRuntime;
use dust_dds::transport::interface::{
    HistoryCache, TransportParticipant, TransportParticipantFactory, TransportStatefulReader,
    TransportStatefulWriter, TransportStatelessReader, TransportStatelessWriter,
};
use dust_dds::transport::types::{
    CacheChange, EntityId, Guid, GuidPrefix, Locator, ProtocolVersion, ReaderProxy,
    ReliabilityKind, VendorId, WriterProxy, ENTITYID_PARTICIPANT, LOCATOR_KIND_UDP_V4,
};
use sf_core::{Error, Result};
use socket2::{Domain, Protocol, SockRef, Socket, Type};

use crate::DdsNetworkConfig;

const MAX_DATAGRAM: usize = 65_507;
const RECEIVE_BUFFER: usize = 1 << 20;
/// Between two looks at the sockets, while there is traffic and while there is none.
const BUSY: Duration = Duration::from_millis(1);
const IDLE: Duration = Duration::from_millis(5);
/// How often writers repeat what readers have not confirmed.
const REPEAT: Duration = Duration::from_millis(50);

pub(crate) type Factory = DomainParticipantFactory<StdRuntime, Loopback>;

/// Serializes setting the pending [`DdsNetworkConfig`] and invoking `create_participant`.
static CREATE_LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
static PENDING_CONFIG: OnceLock<StdMutex<Option<DdsNetworkConfig>>> = OnceLock::new();

fn create_lock() -> &'static StdMutex<()> {
    CREATE_LOCK.get_or_init(|| StdMutex::new(()))
}

fn pending_config() -> &'static StdMutex<Option<DdsNetworkConfig>> {
    PENDING_CONFIG.get_or_init(|| StdMutex::new(None))
}

/// The factory of participants using our configurable UDPv4 RTPS transport.
pub(crate) fn factory() -> &'static Factory {
    static FACTORY: OnceLock<Factory> = OnceLock::new();
    FACTORY.get_or_init(|| {
        let runtime = StdRuntime::new(Executor::new(), TimerDriver::new());
        let host = Ipv4Addr::LOCALHOST.octets();
        let inner = DomainParticipantFactoryAsync::new(
            runtime,
            std::process::id().to_ne_bytes(),
            host,
            Loopback,
        );
        let factory = Factory::new(Box::leak(Box::new(inner)));
        // One announcement a second discovers local, Docker, and K8s peers quickly.
        let often = DustDdsConfigurationBuilder::new()
            .participant_announcement_interval(Duration::from_secs(1))
            .build();
        if let Ok(often) = often {
            let _ = factory.set_configuration(often);
        }
        factory
    })
}

/// Validates sockets and creates a participant configured by `network`.
pub(crate) fn create_participant(
    domain: u16,
    network: DdsNetworkConfig,
) -> Result<DomainParticipant<StdRuntime>> {
    if network.multicast_enabled && !network.multicast_group.is_multicast() {
        return Err(Error::Config(format!(
            "{} is not an IPv4 multicast address",
            network.multicast_group
        )));
    }
    // Pre-flight check so bind/socket errors surface cleanly before entering dust_dds.
    Sockets::open(i32::from(domain), &network)
        .map(drop)
        .map_err(|e| {
            Error::Config(format!(
                "domain {domain} cannot open RTPS network sockets ({}): {e}",
                network.bind_ip
            ))
        })?;

    let _guard = create_lock().lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut slot = pending_config().lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(network);
    }
    let result =
        factory().create_participant(i32::from(domain), QosKind::Default, NO_LISTENER, NO_STATUS);
    // Clear in case creation failed before `Loopback::create_participant` ran.
    {
        let mut slot = pending_config().lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
    result.map_err(|e| Error::Backend(format!("DDS could not create the participant: {e:?}")))
}

/// Tells what would go wrong for loopback, because creating a participant cannot.
#[allow(dead_code)]
pub(crate) fn check(domain: u16) -> Result<()> {
    Sockets::open(i32::from(domain), &DdsNetworkConfig::loopback())
        .map(drop)
        .map_err(|e| {
            Error::Config(format!(
                "domain {domain} cannot be used on this computer: {e}"
            ))
        })
}

pub(crate) fn discovery_port(domain: i32) -> std::io::Result<u16> {
    u16::try_from(7400 + 250 * domain).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

struct Sockets {
    /// Multicast discovery socket (`None` when multicast is disabled, e.g. Kubernetes).
    group: Option<UdpSocket>,
    /// Unicast discovery socket for this participant.
    discovery: UdpSocket,
    /// User data socket for this participant.
    data: UdpSocket,
}

fn open_reusable_udp(bind_addr: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "linux")))]
    socket.set_reuse_port(true)?;
    #[cfg(target_os = "linux")]
    let _ = socket.set_reuse_port(true);
    socket.bind(&bind_addr.into())?;
    Ok(socket.into())
}

impl Sockets {
    fn open(domain: i32, cfg: &DdsNetworkConfig) -> std::io::Result<Self> {
        let bind_ip = if cfg.local_only {
            Ipv4Addr::LOCALHOST
        } else {
            cfg.bind_ip
        };
        let spdp_port = discovery_port(domain)?;

        let group = if cfg.multicast_enabled {
            let group_sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            group_sock.set_reuse_address(true)?;
            #[cfg(unix)]
            group_sock.set_reuse_port(true)?;

            let bind_group_ip = if cfg.local_only {
                // On Windows bind to 127.0.0.1; on Unix bind to the multicast group to stay local.
                if cfg!(windows) {
                    Ipv4Addr::LOCALHOST
                } else {
                    cfg.multicast_group
                }
            } else if cfg!(windows) {
                bind_ip
            } else {
                Ipv4Addr::UNSPECIFIED
            };

            group_sock.bind(&SocketAddr::from((bind_group_ip, spdp_port)).into())?;
            let join_iface = if cfg.local_only {
                Ipv4Addr::LOCALHOST
            } else {
                bind_ip
            };
            group_sock.join_multicast_v4(&cfg.multicast_group, &join_iface)?;
            Some(UdpSocket::from(group_sock))
        } else {
            None
        };

        let discovery = match cfg.discovery_port {
            Some(port) if port > 0 => open_reusable_udp(SocketAddr::from((bind_ip, port)))?,
            Some(_) => UdpSocket::bind((bind_ip, 0))?,
            None if !cfg.multicast_enabled => {
                // In unicast-only environments (e.g. Kubernetes), prefer the well-known SPDP port
                // so peer pods can reach us at `pod.headless-svc:<spdp_port>`, falling back to an
                // ephemeral port if another local participant already holds it.
                open_reusable_udp(SocketAddr::from((bind_ip, spdp_port)))
                    .or_else(|_| UdpSocket::bind((bind_ip, 0)))?
            }
            None => UdpSocket::bind((bind_ip, 0))?,
        };

        let data = match cfg.data_port {
            Some(port) if port > 0 => open_reusable_udp(SocketAddr::from((bind_ip, port)))?,
            _ => UdpSocket::bind((bind_ip, 0))?,
        };

        for socket in group.iter().chain([&discovery, &data]) {
            socket.set_nonblocking(true)?;
            let _ = SockRef::from(socket).set_recv_buffer_size(RECEIVE_BUFFER);
        }

        if cfg.multicast_enabled {
            let mcast_iface = if cfg.local_only {
                Ipv4Addr::LOCALHOST
            } else {
                bind_ip
            };
            if !mcast_iface.is_unspecified() {
                let _ = SockRef::from(&data).set_multicast_if_v4(&mcast_iface);
            }
            let _ = data.set_multicast_loop_v4(true);
        }

        Ok(Self {
            group,
            discovery,
            data,
        })
    }
}

fn resolve_unicast_peers(peers: &[String]) -> Vec<Locator> {
    let mut locators = Vec::new();
    for peer in peers {
        let trimmed = peer.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(addrs) = trimmed.to_socket_addrs() {
            for addr in addrs {
                if let IpAddr::V4(ip) = addr.ip() {
                    let loc = locator_v4(ip, addr.port());
                    if !locators.contains(&loc) {
                        locators.push(loc);
                    }
                }
            }
        }
    }
    locators
}

/// Queries the OS routing table for a non-loopback IPv4 address without sending packets.
pub(crate) fn detect_non_loopback_ipv4() -> Option<Ipv4Addr> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    for target in [
        SocketAddr::from((Ipv4Addr::new(8, 8, 8, 8), 80)),
        SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 80)),
        SocketAddr::from((Ipv4Addr::new(10, 255, 255, 1), 80)),
    ] {
        if probe.connect(target).is_ok() {
            if let Ok(SocketAddr::V4(local)) = probe.local_addr() {
                let ip = *local.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
    }
    None
}

pub(crate) fn resolve_advertised_ip_with<F: FnOnce() -> Option<Ipv4Addr>>(
    cfg: &DdsNetworkConfig,
    detect_lan_ip: F,
) -> Ipv4Addr {
    if cfg.local_only {
        Ipv4Addr::LOCALHOST
    } else if let Some(ip) = cfg.advertised_ip {
        ip
    } else if !cfg.bind_ip.is_unspecified() {
        cfg.bind_ip
    } else {
        detect_lan_ip()
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
            .unwrap_or(Ipv4Addr::LOCALHOST)
    }
}

pub(crate) struct Loopback;

impl TransportParticipantFactory for Loopback {
    type TransportParticipant = LoopbackParticipant;

    async fn create_participant(
        &self,
        guid_prefix: GuidPrefix,
        domain_id: i32,
    ) -> Self::TransportParticipant {
        let cfg = pending_config()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_else(DdsNetworkConfig::loopback);

        let sockets = Sockets::open(domain_id, &cfg).expect("rtps sockets");
        let advertised_ip = resolve_advertised_ip_with(&cfg, detect_non_loopback_ipv4);

        let make_locator = |socket: &UdpSocket| {
            let port = socket.local_addr().map_or(0, |a| a.port());
            locator_v4(advertised_ip, port)
        };

        let spdp_port = discovery_port(domain_id).unwrap_or_default();
        let mut discovery_targets = Vec::new();
        if cfg.multicast_enabled {
            discovery_targets.push(locator_v4(cfg.multicast_group, spdp_port));
        }
        if !cfg.local_only {
            discovery_targets.extend(resolve_unicast_peers(&cfg.unicast_peers));
        }

        let writer = Writer {
            guid_prefix,
            socket: Arc::new(sockets.data.try_clone().expect("a second socket handle")),
            local_only: cfg.local_only,
            multicast_group: cfg.multicast_group,
        };
        let (add, added) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let local_only = cfg.local_only;
        let fragment_size = cfg.rtps_fragment_size();
        let participant = LoopbackParticipant {
            guid: Guid::new(guid_prefix, ENTITYID_PARTICIPANT),
            data: vec![make_locator(&sockets.data)],
            discovery: vec![make_locator(&sockets.discovery)],
            group: discovery_targets,
            writer: writer.clone(),
            add,
            stop: stop.clone(),
            fragment_size,
        };
        std::thread::Builder::new()
            .name(if local_only {
                "dds-loopback".into()
            } else {
                "dds-rtps-udp".into()
            })
            .spawn(move || receive(&sockets, &writer, &added, &stop, local_only))
            .expect("a thread for the participant");
        participant
    }
}

fn locator_v4(ip: Ipv4Addr, port: u16) -> Locator {
    let mut address = [0; 16];
    address[12..].copy_from_slice(&ip.octets());
    Locator::new(LOCATOR_KIND_UDP_V4, u32::from(port), address)
}

enum Entity {
    StatelessReader(RtpsStatelessReader),
    Reader(Arc<Mutex<RtpsStatefulReader>>),
    Writer(Arc<Mutex<RtpsStatefulWriter>>),
}

/// Handles everything that arrives for one participant, until it is dropped.
fn receive(
    sockets: &Sockets,
    writer: &Writer,
    added: &Receiver<Entity>,
    stop: &AtomicBool,
    local_only: bool,
) {
    let mut stateless = Vec::new();
    let mut readers: Vec<Arc<Mutex<RtpsStatefulReader>>> = Vec::new();
    let mut writers: Vec<Arc<Mutex<RtpsStatefulWriter>>> = Vec::new();
    let mut buffer = vec![0; MAX_DATAGRAM];
    let mut last = Instant::now();
    let mut repeat = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        for entity in added.try_iter() {
            match entity {
                Entity::StatelessReader(reader) => stateless.push(reader),
                Entity::Reader(reader) => readers.push(reader),
                Entity::Writer(writer) => writers.push(writer),
            }
        }
        let mut any = false;
        for socket in sockets
            .group
            .iter()
            .chain([&sockets.discovery, &sockets.data])
        {
            let Ok((size, from)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            any = true;
            if size == 0 || (local_only && !from.ip().is_loopback()) {
                continue;
            }
            let datagram = &buffer[..size];
            block_on(async {
                for reader in &mut stateless {
                    let _ = reader.process_message(datagram).await;
                }
                for reader in &readers {
                    let mut reader = reader.lock().await;
                    let _ = reader.process_message(datagram, writer).await;
                }
                for entity in &writers {
                    let mut entity = entity.lock().await;
                    let _ = entity.process_message(datagram, writer, &Now).await;
                }
            });
        }
        if repeat.elapsed() >= REPEAT {
            repeat = Instant::now();
            block_on(async {
                for entity in &writers {
                    entity.lock().await.write_message(writer, &Now).await;
                }
            });
        }
        if any {
            last = Instant::now();
        } else {
            let pause = if last.elapsed() < Duration::from_secs(1) {
                BUSY
            } else {
                IDLE
            };
            std::thread::sleep(pause);
        }
    }
}

struct Now;

impl Clock for Now {
    fn now(&self) -> Duration {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
    }
}

#[derive(Clone)]
struct Writer {
    guid_prefix: GuidPrefix,
    socket: Arc<UdpSocket>,
    local_only: bool,
    multicast_group: Ipv4Addr,
}

impl WriteMessage for Writer {
    async fn write_message(&self, datagram: &[u8], locators: &[Locator]) {
        for locator in locators {
            if locator.kind() != LOCATOR_KIND_UDP_V4 {
                continue;
            }
            let a = locator.address();
            let ip = Ipv4Addr::new(a[12], a[13], a[14], a[15]);
            if ip.is_unspecified() {
                continue;
            }
            if self.local_only && !(ip.is_loopback() || ip == self.multicast_group) {
                continue;
            }
            if let Ok(port) = u16::try_from(locator.port()) {
                if port == 0 {
                    continue;
                }
                for _ in 0..100 {
                    match self.socket.send_to(datagram, (ip, port)) {
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(BUSY);
                        }
                        _ => break,
                    }
                }
            }
        }
    }

    fn guid_prefix(&self) -> GuidPrefix {
        self.guid_prefix
    }
}

pub(crate) struct LoopbackParticipant {
    guid: Guid,
    data: Vec<Locator>,
    discovery: Vec<Locator>,
    group: Vec<Locator>,
    writer: Writer,
    add: Sender<Entity>,
    stop: Arc<AtomicBool>,
    fragment_size: usize,
}

impl Drop for LoopbackParticipant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl LoopbackParticipant {
    fn entity(&self, id: EntityId) -> Guid {
        Guid::new(self.guid.prefix(), id)
    }
}

impl TransportParticipant for LoopbackParticipant {
    type StatelessReader = StatelessReader;
    type StatefulReader = StatefulReader;
    type StatelessWriter = StatelessWriter;
    type StatefulWriter = StatefulWriter;

    fn guid(&self) -> Guid {
        self.guid
    }
    fn protocol_version(&self) -> ProtocolVersion {
        PROTOCOLVERSION
    }
    fn vendor_id(&self) -> VendorId {
        VENDOR_ID_S2E
    }
    fn metatraffic_unicast_locator_list(&self) -> &[Locator] {
        &self.discovery
    }
    fn metatraffic_multicast_locator_list(&self) -> &[Locator] {
        &self.group
    }
    fn default_unicast_locator_list(&self) -> &[Locator] {
        &self.data
    }
    fn default_multicast_locator_list(&self) -> &[Locator] {
        &[]
    }

    async fn create_stateless_reader(
        &mut self,
        id: EntityId,
        cache: Box<dyn HistoryCache>,
    ) -> StatelessReader {
        let guid = self.entity(id);
        let reader = RtpsStatelessReader::new(guid, cache);
        let _ = self.add.send(Entity::StatelessReader(reader));
        StatelessReader { guid }
    }

    async fn create_stateless_writer(&mut self, id: EntityId) -> StatelessWriter {
        StatelessWriter {
            rtps: RtpsStatelessWriter::new(self.entity(id)),
            writer: self.writer.clone(),
        }
    }

    async fn create_stateful_reader(
        &mut self,
        id: EntityId,
        reliability: ReliabilityKind,
        cache: Box<dyn HistoryCache>,
    ) -> StatefulReader {
        let guid = self.entity(id);
        let rtps = Arc::new(Mutex::new(RtpsStatefulReader::new(
            guid,
            cache,
            reliability,
        )));
        let _ = self.add.send(Entity::Reader(rtps.clone()));
        StatefulReader { guid, rtps }
    }

    async fn create_stateful_writer(
        &mut self,
        id: EntityId,
        _reliability: ReliabilityKind,
    ) -> StatefulWriter {
        let guid = self.entity(id);
        let rtps = Arc::new(Mutex::new(RtpsStatefulWriter::new(
            guid,
            self.fragment_size,
        )));
        let _ = self.add.send(Entity::Writer(rtps.clone()));
        StatefulWriter {
            guid,
            rtps,
            writer: self.writer.clone(),
            default: self.data.clone(),
        }
    }
}

pub(crate) struct StatelessReader {
    guid: Guid,
}

impl TransportStatelessReader for StatelessReader {
    fn guid(&self) -> Guid {
        self.guid
    }
}

pub(crate) struct StatelessWriter {
    rtps: RtpsStatelessWriter,
    writer: Writer,
}

impl TransportStatelessWriter for StatelessWriter {
    fn guid(&self) -> Guid {
        self.rtps.guid()
    }
    fn history_cache(&mut self) -> &mut dyn HistoryCache {
        self
    }
    fn add_reader_locator(&mut self, locator: Locator) {
        self.rtps.reader_locator_add(locator);
    }
    fn remove_reader_locator(&mut self, locator: &Locator) {
        self.rtps.reader_locator_remove(*locator);
    }
}

type Done<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

impl HistoryCache for StatelessWriter {
    fn add_change(&mut self, change: CacheChange) -> Done<'_> {
        self.rtps.add_change(change);
        Box::pin(self.rtps.behavior(&mut self.writer))
    }
    fn remove_change(&mut self, sequence_number: i64) -> Done<'static> {
        self.rtps.remove_change(sequence_number);
        Box::pin(async {})
    }
}

pub(crate) struct StatefulWriter {
    guid: Guid,
    rtps: Arc<Mutex<RtpsStatefulWriter>>,
    writer: Writer,
    default: Vec<Locator>,
}

impl TransportStatefulWriter for StatefulWriter {
    fn guid(&self) -> Guid {
        self.guid
    }
    fn history_cache(&mut self) -> &mut dyn HistoryCache {
        self
    }
    async fn is_change_acknowledged(&self, sequence_number: i64) -> bool {
        let writer = self.rtps.lock().await;
        writer.is_change_acknowledged(sequence_number)
    }
    async fn add_matched_reader(&mut self, mut reader: ReaderProxy) {
        if reader.unicast_locator_list.is_empty() {
            reader.unicast_locator_list.clone_from(&self.default);
        }
        self.rtps.lock().await.add_matched_reader(&reader);
    }
    async fn remove_matched_reader(&mut self, reader: Guid) {
        self.rtps.lock().await.delete_matched_reader(reader);
    }
}

impl HistoryCache for StatefulWriter {
    fn add_change(&mut self, change: CacheChange) -> Done<'_> {
        Box::pin(async move {
            let mut writer = self.rtps.lock().await;
            writer.add_change(change);
            writer.write_message(&self.writer, &Now).await;
        })
    }
    fn remove_change(&mut self, sequence_number: i64) -> Done<'static> {
        let rtps = self.rtps.clone();
        Box::pin(async move { rtps.lock().await.remove_change(sequence_number) })
    }
}

pub(crate) struct StatefulReader {
    guid: Guid,
    rtps: Arc<Mutex<RtpsStatefulReader>>,
}

impl TransportStatefulReader for StatefulReader {
    fn guid(&self) -> Guid {
        self.guid
    }
    async fn is_historical_data_received(&self) -> bool {
        self.rtps.lock().await.is_historical_data_received()
    }
    async fn add_matched_writer(&mut self, writer: WriterProxy) {
        self.rtps.lock().await.add_matched_writer(&writer);
    }
    async fn remove_matched_writer(&mut self, writer: Guid) {
        self.rtps.lock().await.delete_matched_writer(writer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_mode_advertised_ip_prefers_detected_non_loopback_ipv4() {
        let lan_cfg = DdsNetworkConfig {
            bind_ip: Ipv4Addr::UNSPECIFIED,
            advertised_ip: None,
            local_only: false,
            ..DdsNetworkConfig::default()
        };
        let detected = Ipv4Addr::new(192, 168, 10, 42);
        assert_eq!(
            resolve_advertised_ip_with(&lan_cfg, || Some(detected)),
            detected
        );
        // Falls back to localhost only when no non-loopback interface can be detected.
        assert_eq!(
            resolve_advertised_ip_with(&lan_cfg, || None),
            Ipv4Addr::LOCALHOST
        );
        // Local-only always advertises 127.0.0.1 even if a LAN IP is detected.
        let local_cfg = DdsNetworkConfig::loopback();
        assert_eq!(
            resolve_advertised_ip_with(&local_cfg, || Some(detected)),
            Ipv4Addr::LOCALHOST
        );
        // Explicit advertised_ip wins over auto-detection.
        let explicit = DdsNetworkConfig {
            bind_ip: Ipv4Addr::UNSPECIFIED,
            advertised_ip: Some(Ipv4Addr::new(10, 42, 0, 9)),
            local_only: false,
            ..DdsNetworkConfig::default()
        };
        assert_eq!(
            resolve_advertised_ip_with(&explicit, || Some(detected)),
            Ipv4Addr::new(10, 42, 0, 9)
        );
    }

    #[test]
    fn explicit_data_port_binds_requested_udp_port() {
        // Probe a free port first, then release and bind via Sockets::open.
        let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);

        let cfg = DdsNetworkConfig {
            bind_ip: Ipv4Addr::LOCALHOST,
            multicast_enabled: false,
            local_only: false,
            discovery_port: Some(0),
            data_port: Some(port),
            ..DdsNetworkConfig::default()
        };
        let sockets = Sockets::open(0, &cfg).expect("open RTPS sockets with fixed data_port");
        assert_eq!(sockets.data.local_addr().unwrap().port(), port);
    }

    #[test]
    fn selected_data_interface_ip_takes_priority_over_management_fallback() {
        // Multi-NIC scenario: eth0 management (10.244.0.15), net1 OVS data (192.168.100.11).
        let mgmt_ip = Ipv4Addr::new(10, 244, 0, 15);
        let ovs_data_ip = Ipv4Addr::new(192, 168, 100, 11);
        let explicit_adv = Ipv4Addr::new(203, 0, 113, 7);

        // 1) Explicit advertised_ip always wins.
        let cfg_explicit = DdsNetworkConfig {
            bind_ip: ovs_data_ip,
            advertised_ip: Some(explicit_adv),
            local_only: false,
            ..DdsNetworkConfig::default()
        };
        assert_eq!(
            resolve_advertised_ip_with(&cfg_explicit, || Some(mgmt_ip)),
            explicit_adv
        );

        // 2) Without explicit advertised_ip, selected data interface (net1) wins over management fallback.
        let cfg_data_nic = DdsNetworkConfig {
            bind_ip: ovs_data_ip,
            advertised_ip: None,
            local_only: false,
            ..DdsNetworkConfig::default()
        };
        assert_eq!(
            resolve_advertised_ip_with(&cfg_data_nic, || Some(mgmt_ip)),
            ovs_data_ip
        );

        // 3) Wildcard bind falls back to detected non-loopback IPv4.
        let cfg_wildcard = DdsNetworkConfig {
            bind_ip: Ipv4Addr::UNSPECIFIED,
            advertised_ip: None,
            local_only: false,
            ..DdsNetworkConfig::default()
        };
        assert_eq!(
            resolve_advertised_ip_with(&cfg_wildcard, || Some(mgmt_ip)),
            mgmt_ip
        );
    }

    #[test]
    fn rtps_fragment_size_adapts_to_overlay_mtu() {
        let mut cfg = DdsNetworkConfig::default();
        assert_eq!(cfg.rtps_fragment_size(), 1344);
        cfg.mtu = Some(1500);
        assert_eq!(cfg.rtps_fragment_size(), 1344);
        // VXLAN / OVS overlay (1450 MTU -> 1294 B fragment to avoid IP fragmentation)
        cfg.mtu = Some(1450);
        assert_eq!(cfg.rtps_fragment_size(), 1294);
        // WireGuard / tunnel (1280 MTU -> 1124 B fragment)
        cfg.mtu = Some(1280);
        assert_eq!(cfg.rtps_fragment_size(), 1124);
        // Jumbo frame (9000 MTU -> 8844 B fragment)
        cfg.mtu = Some(9000);
        assert_eq!(cfg.rtps_fragment_size(), 8844);
    }
}
