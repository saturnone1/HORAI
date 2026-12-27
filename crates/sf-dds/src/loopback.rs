//! RTPS over UDP that never leaves this computer.
//!
//! The UDP transport of `dust_dds` announces participants on every network adapter, even when it
//! is limited to one for data. For samples and first steps that is not acceptable, so this one
//! binds, joins and sends on the loopback adapter only and ignores everything else. It speaks the
//! same protocol on the same ports, so other DDS programs on this computer still find it.
//!
//! The structure follows `rtps_udp_transport` of `dust_dds` 0.13 (Apache-2.0), whose protocol
//! code it uses. Unlike that one it ends its thread and frees its sockets with the participant.

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_lock::Mutex;
use dust_dds::configuration::DustDdsConfigurationBuilder;
use dust_dds::dds_async::domain_participant_factory::DomainParticipantFactoryAsync;
use dust_dds::domain::domain_participant_factory::DomainParticipantFactory;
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

/// Default group of the RTPS specification.
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 0, 1);
const MAX_DATAGRAM: usize = 65_507;
const FRAGMENT: usize = 1344;
const RECEIVE_BUFFER: usize = 1 << 20;
/// Between two looks at the sockets, while there is traffic and while there is none.
const BUSY: Duration = Duration::from_millis(1);
const IDLE: Duration = Duration::from_millis(5);
/// How often writers repeat what readers have not confirmed.
const REPEAT: Duration = Duration::from_millis(50);

pub(crate) type Factory = DomainParticipantFactory<StdRuntime, Loopback>;

/// The factory of participants that stay on this computer.
pub(crate) fn factory() -> &'static Factory {
    static FACTORY: OnceLock<Factory> = OnceLock::new();
    FACTORY.get_or_init(|| {
        let runtime = StdRuntime::new(Executor::new(), TimerDriver::new());
        // The process and this address make the GUIDs differ from those of the other factory.
        let host = Ipv4Addr::LOCALHOST.octets();
        let inner = DomainParticipantFactoryAsync::new(
            runtime,
            std::process::id().to_ne_bytes(),
            host,
            Loopback,
        );
        let factory = Factory::new(Box::leak(Box::new(inner)));
        // One announcement a second is nothing on loopback and finds others sooner.
        let often = DustDdsConfigurationBuilder::new()
            .participant_announcement_interval(Duration::from_secs(1))
            .build();
        if let Ok(often) = often {
            let _ = factory.set_configuration(often);
        }
        factory
    })
}

/// Tells what would go wrong, because creating a participant cannot.
pub(crate) fn check(domain: u16) -> Result<()> {
    Sockets::open(i32::from(domain)).map(drop).map_err(|e| {
        Error::Config(format!(
            "domain {domain} cannot be used on this computer: {e}"
        ))
    })
}

fn discovery_port(domain: i32) -> std::io::Result<u16> {
    u16::try_from(7400 + 250 * domain).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

struct Sockets {
    /// Discovery to everybody.
    group: UdpSocket,
    /// Discovery to this participant.
    discovery: UdpSocket,
    data: UdpSocket,
}

impl Sockets {
    fn open(domain: i32) -> std::io::Result<Self> {
        let group = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        group.set_reuse_address(true)?;
        #[cfg(unix)]
        group.set_reuse_port(true)?;
        // Each system lets only this address take the group without what networks send.
        let address = if cfg!(windows) {
            Ipv4Addr::LOCALHOST
        } else {
            GROUP
        };
        group.bind(&SocketAddr::from((address, discovery_port(domain)?)).into())?;
        group.join_multicast_v4(&GROUP, &Ipv4Addr::LOCALHOST)?;
        let sockets = Self {
            group: group.into(),
            discovery: UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?,
            data: UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?,
        };
        for socket in [&sockets.group, &sockets.discovery, &sockets.data] {
            socket.set_nonblocking(true)?;
            let _ = SockRef::from(socket).set_recv_buffer_size(RECEIVE_BUFFER);
        }
        SockRef::from(&sockets.data).set_multicast_if_v4(&Ipv4Addr::LOCALHOST)?;
        sockets.data.set_multicast_loop_v4(true)?;
        Ok(sockets)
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
        // `check` opened the same sockets a moment ago.
        let sockets = Sockets::open(domain_id).expect("loopback sockets");
        let locator = |socket: &UdpSocket| {
            let port = socket.local_addr().map_or(0, |a| a.port());
            local(Ipv4Addr::LOCALHOST, port)
        };
        let port = discovery_port(domain_id).unwrap_or_default();
        let writer = Writer {
            guid_prefix,
            socket: Arc::new(sockets.data.try_clone().expect("a second socket handle")),
        };
        let (add, added) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let participant = LoopbackParticipant {
            guid: Guid::new(guid_prefix, ENTITYID_PARTICIPANT),
            data: vec![locator(&sockets.data)],
            discovery: vec![locator(&sockets.discovery)],
            group: vec![local(GROUP, port)],
            writer: writer.clone(),
            add,
            stop: stop.clone(),
        };
        std::thread::Builder::new()
            .name("dds-loopback".into())
            .spawn(move || receive(&sockets, &writer, &added, &stop))
            .expect("a thread for the participant");
        participant
    }
}

fn local(ip: Ipv4Addr, port: u16) -> Locator {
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
fn receive(sockets: &Sockets, writer: &Writer, added: &Receiver<Entity>, stop: &AtomicBool) {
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
        for socket in [&sockets.group, &sockets.discovery, &sockets.data] {
            let Ok((size, from)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            any = true;
            // The group may also be joined for a network by another program of this computer.
            if size == 0 || !from.ip().is_loopback() {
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
}

impl WriteMessage for Writer {
    async fn write_message(&self, datagram: &[u8], locators: &[Locator]) {
        for locator in locators {
            let a = locator.address();
            let ip = Ipv4Addr::new(a[12], a[13], a[14], a[15]);
            let port = u16::try_from(locator.port());
            // Peers also announce the addresses they have on a network.
            let here = locator.kind() == LOCATOR_KIND_UDP_V4 && (ip.is_loopback() || ip == GROUP);
            if let (true, Ok(port)) = (here, port) {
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
        let rtps = Arc::new(Mutex::new(RtpsStatefulWriter::new(guid, FRAGMENT)));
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
