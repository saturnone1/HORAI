//! Pure-Rust standard DDSI-RTPS (UDPv4) transport backed by `dust_dds`.
//!
//! Works without any commercial SDK or C/C++ native library (100% pure Rust, `#![forbid(unsafe_code)]`)
//! and interoperates with standard DDSI-RTPS peers (RTI Connext, Fast DDS, Cyclone DDS, OpenDDS)
//! using OMG CDR encapsulation (`CDR_LE` / `CDR_BE`) and standard Reliability, Durability,
//! History, and Partition QoS policies parsed from RTI/OMG XML.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use dust_dds::dds_async::data_reader::DataReaderAsync;
use dust_dds::dds_async::data_writer::DataWriterAsync;
use dust_dds::domain::domain_participant::DomainParticipant;
use dust_dds::domain::domain_participant_factory::DomainParticipantFactory;
use dust_dds::infrastructure::error::{DdsError, DdsResult};
use dust_dds::infrastructure::qos::{
    DataReaderQos, DataWriterQos, PublisherQos, QosKind, SubscriberQos,
};
use dust_dds::infrastructure::qos_policy::{
    DeadlineQosPolicy, DestinationOrderQosPolicy, DestinationOrderQosPolicyKind,
    DurabilityQosPolicy, DurabilityQosPolicyKind, HistoryQosPolicy, HistoryQosPolicyKind, Length,
    LifespanQosPolicy, OwnershipQosPolicy, OwnershipQosPolicyKind, OwnershipStrengthQosPolicy,
    PartitionQosPolicy, QosPolicyId, ReliabilityQosPolicy, ReliabilityQosPolicyKind,
    ResourceLimitsQosPolicy, TimeBasedFilterQosPolicy,
};
use dust_dds::infrastructure::sample_info::{InstanceStateKind, SampleInfo as DdsSampleInfo};
use dust_dds::infrastructure::status::{
    OfferedIncompatibleQosStatus, QosPolicyCount, RequestedIncompatibleQosStatus, StatusKind,
    NO_STATUS,
};
use dust_dds::infrastructure::time::{Duration as DdsDuration, DurationKind, Time};
use dust_dds::infrastructure::type_support::{DdsDeserialize, DdsSerialize, TypeSupport};
use dust_dds::listener::NO_LISTENER;
use dust_dds::publication::data_writer::DataWriter;
use dust_dds::publication::data_writer_listener::DataWriterListener;
use dust_dds::std_runtime::StdRuntime;
use dust_dds::subscription::data_reader::DataReader;
use dust_dds::subscription::data_reader_listener::DataReaderListener;
use dust_dds::topic_definition::topic_description::TopicDescription;
use dust_dds::xtypes::dynamic_type::{
    DynamicType, DynamicTypeMember, ExtensibilityKind, ObjectName, TypeDescriptor,
};
use dust_dds::xtypes::error::XTypesError;
use dust_dds::xtypes::type_object::{TypeKind, TK_STRUCTURE};
use sf_core::{
    Capabilities, Error, Event, InstanceState, Message, Payload, Result, SampleInfo, Side,
    SourceTime, Status, TimeDomain, Transport,
};

use crate::cdr::{check_value, decode_cdr, encode_cdr_le, CDR_LE_HEADER};
use crate::documents::TopicPlan;
use crate::loopback;
use crate::qos::EndpointQos;
use crate::xml_schema::{
    DdsXmlSchema, DurabilityKind, EndpointBinding, HistoryKind, QosSpec, ReliabilityKind,
};
use crate::{capabilities, DdsConfig, DdsNetworkConfig};

/// Dynamic no-key CDR payload carrying raw CDR bytes (without the 4-byte RTPS encapsulation header).
#[derive(Debug, Clone)]
struct RawCdr {
    bytes: Vec<u8>,
    little_endian: bool,
    /// RepresentationIdentifier of the encapsulation header.
    representation: u16,
}

struct RawCdrDynamicType;

impl DynamicType for RawCdrDynamicType {
    fn get_descriptor(&self) -> std::result::Result<TypeDescriptor, XTypesError> {
        Ok(TypeDescriptor {
            kind: TK_STRUCTURE,
            name: ObjectName::from("HoraiDynamicCdr"),
            extensibility_kind: ExtensibilityKind::Final,
            is_nested: false,
        })
    }

    fn get_name(&self) -> ObjectName {
        ObjectName::from("HoraiDynamicCdr")
    }

    fn get_kind(&self) -> TypeKind {
        TK_STRUCTURE
    }

    fn get_member_count(&self) -> u32 {
        0
    }

    fn get_member_by_index(
        &self,
        _index: u32,
    ) -> std::result::Result<&dyn DynamicTypeMember, XTypesError> {
        Err(XTypesError::InvalidIndex)
    }
}

impl TypeSupport for RawCdr {
    fn get_type_name() -> &'static str {
        "HoraiDynamicCdr"
    }

    fn get_type() -> impl DynamicType {
        RawCdrDynamicType
    }
}

impl DdsSerialize for RawCdr {
    fn serialize_data(&self) -> DdsResult<Vec<u8>> {
        let mut out = Vec::with_capacity(4 + self.bytes.len() + 3);
        out.extend_from_slice(&CDR_LE_HEADER);
        out.extend_from_slice(&self.bytes);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        Ok(out)
    }
}

impl<'de> DdsDeserialize<'de> for RawCdr {
    fn deserialize_data(serialized_data: &'de [u8]) -> DdsResult<Self> {
        if serialized_data.len() < 4 {
            return Err(DdsError::BadParameter);
        }
        let representation = u16::from_be_bytes([serialized_data[0], serialized_data[1]]);
        let little_endian = match representation {
            0x0001 | 0x0003 | 0x0007 | 0x0009 => true,
            0x0000 | 0x0002 | 0x0006 | 0x0008 => false,
            _ => return Err(DdsError::BadParameter),
        };
        Ok(Self {
            bytes: serialized_data[4..].to_vec(),
            little_endian,
            representation,
        })
    }
}

struct WriterEntry {
    binding: EndpointBinding,
    writer: DataWriter<StdRuntime, RawCdr>,
    deadline: Option<Deadline>,
    matched: usize,
}

struct ReaderEntry {
    binding: EndpointBinding,
    reader: DataReader<StdRuntime, RawCdr>,
    deadline: Option<Deadline>,
    matched: usize,
}

/// Watches the time between two samples. The listeners of `dust_dds` report every period
/// without one, for each sample sent before; one notice per silence is enough here.
struct Deadline {
    topic: String,
    side: Side,
    period: Duration,
    /// The last sample, until the silence after it was reported.
    last: Option<Instant>,
    count: u32,
}

impl Deadline {
    fn watch(topic: &str, side: Side, qos: &EndpointQos) -> Option<Self> {
        Some(Self {
            topic: topic.to_owned(),
            side,
            period: Duration::from_nanos(qos.deadline_ns?),
            last: None,
            count: 0,
        })
    }

    fn sample(&mut self) {
        self.last = Some(Instant::now());
    }

    fn missed(&mut self) -> Option<Event> {
        self.last.filter(|last| last.elapsed() > self.period)?;
        self.last = None;
        self.count += 1;
        Some(Event::Status(Status::DeadlineMissed {
            topic: self.topic.clone(),
            side: self.side,
            count: self.count,
        }))
    }
}

fn failed(what: &str, e: DdsError) -> Error {
    Error::Backend(format!("DDS could not create the {what}: {e:?}"))
}

/// A session by topic: [`RtpsTransport::open_topics`].
#[derive(Debug, Clone)]
pub struct TopicsConfig {
    /// Holds the types of all topics.
    pub schema: DdsXmlSchema,
    pub domain: u16,
    /// Use the loopback adapter only, so that nothing leaves this computer.
    pub local_only: bool,
    /// Optional environment-specific RTPS network transport settings.
    pub network: Option<DdsNetworkConfig>,
    pub topics: Vec<TopicPlan>,
}

const COUNT_EVERY: Duration = Duration::from_millis(250);

/// Passes on what happens to one writer or reader.
struct Watcher {
    topic: String,
    side: Side,
    events: mpsc::Sender<Status>,
}

/// Numbers of the DDS specification.
fn policy_name(id: QosPolicyId) -> String {
    let name = match id {
        2 => "durability",
        3 => "presentation",
        4 => "deadline",
        5 => "latency_budget",
        6 => "ownership",
        8 => "liveliness",
        10 => "partition",
        11 => "reliability",
        12 => "destination_order",
        23 => "data_representation",
        other => return format!("policy {other}"),
    };
    name.to_owned()
}

impl Watcher {
    fn mismatch(&self, total: i32, policies: &[QosPolicyCount]) {
        let _ = self.events.send(Status::QosMismatch {
            topic: self.topic.clone(),
            side: self.side,
            policies: policies.iter().map(|p| policy_name(p.policy_id)).collect(),
            count: u32::try_from(total).unwrap_or_default(),
        });
    }
}

impl DataWriterListener<StdRuntime, RawCdr> for Watcher {
    async fn on_offered_incompatible_qos(
        &mut self,
        _: DataWriterAsync<StdRuntime, RawCdr>,
        status: OfferedIncompatibleQosStatus,
    ) {
        self.mismatch(status.total_count, &status.policies);
    }
}

impl DataReaderListener<StdRuntime, RawCdr> for Watcher {
    async fn on_requested_incompatible_qos(
        &mut self,
        _: DataReaderAsync<StdRuntime, RawCdr>,
        status: RequestedIncompatibleQosStatus,
    ) {
        self.mismatch(status.total_count, &status.policies);
    }
}

pub struct RtpsTransport {
    caps: Capabilities,
    schema: DdsXmlSchema,
    participant: Option<DomainParticipant<StdRuntime>>,
    writers: HashMap<String, WriterEntry>,
    readers: Vec<ReaderEntry>,
    /// Notices of the listeners; `None` for a session by writer and reader name.
    statuses: Option<mpsc::Receiver<Status>>,
    custom_transport: bool,
    /// When the matched readers and writers were last counted.
    counted: Instant,
    closed: bool,
}

impl RtpsTransport {
    pub fn open(cfg: DdsConfig) -> Result<Self> {
        let schema = DdsXmlSchema::parse_file(&crate::resolve_xml_path(&cfg.xml_path)?)?;

        let bind = |names: &[String], resolve: &dyn Fn(&str) -> Result<EndpointBinding>| {
            let bound = names.iter().map(|name| Ok((name.clone(), resolve(name)?)));
            let bound = bound.collect::<Result<Vec<_>>>()?;
            for (_, binding) in &bound {
                schema.validate_type(&binding.type_name)?;
            }
            Ok::<_, Error>(bound)
        };
        let domain_id = schema.domain_in(&cfg.participant)?;
        let writer_bindings = bind(&cfg.writers, &|n| schema.writer_in(&cfg.participant, n))?;
        let reader_bindings = bind(&cfg.readers, &|n| schema.reader_in(&cfg.participant, n))?;

        let (participant, custom_transport) = if let Some(network) = cfg.network {
            (loopback::create_participant(domain_id, network)?, true)
        } else {
            let factory = DomainParticipantFactory::get_instance();
            let participant = factory
                .create_participant(
                    i32::from(domain_id),
                    QosKind::Default,
                    NO_LISTENER,
                    NO_STATUS,
                )
                .map_err(|e| Error::Backend(format!("RTPS create_participant failed: {e:?}")))?;
            (participant, false)
        };

        let mut topics: HashMap<String, (String, TopicDescription<StdRuntime>)> = HashMap::new();

        let mut writers = HashMap::new();
        for (wname, binding) in writer_bindings {
            let topic = get_or_create_topic(
                &participant,
                &mut topics,
                &binding.topic,
                &binding.type_name,
            )?;

            let pub_qos = build_publisher_qos(&binding.qos);
            let publisher = participant
                .create_publisher(QosKind::Specific(pub_qos), NO_LISTENER, NO_STATUS)
                .map_err(|e| Error::Backend(format!("RTPS create_publisher failed: {e:?}")))?;

            let dw_qos = build_writer_qos(&binding.qos);
            let writer = publisher
                .create_datawriter::<RawCdr>(
                    &topic,
                    QosKind::Specific(dw_qos),
                    NO_LISTENER,
                    NO_STATUS,
                )
                .map_err(|e| Error::Backend(format!("RTPS create_datawriter failed: {e:?}")))?;
            let entry = WriterEntry {
                binding,
                writer,
                deadline: None,
                matched: 0,
            };
            writers.insert(wname, entry);
        }

        let mut readers = Vec::new();
        for (_, binding) in reader_bindings {
            let topic = get_or_create_topic(
                &participant,
                &mut topics,
                &binding.topic,
                &binding.type_name,
            )?;

            let sub_qos = build_subscriber_qos(&binding.qos);
            let subscriber = participant
                .create_subscriber(QosKind::Specific(sub_qos), NO_LISTENER, NO_STATUS)
                .map_err(|e| Error::Backend(format!("RTPS create_subscriber failed: {e:?}")))?;

            let dr_qos = build_reader_qos(&binding.qos);
            let reader = subscriber
                .create_datareader::<RawCdr>(
                    &topic,
                    QosKind::Specific(dr_qos),
                    NO_LISTENER,
                    NO_STATUS,
                )
                .map_err(|e| Error::Backend(format!("RTPS create_datareader failed: {e:?}")))?;
            readers.push(ReaderEntry {
                binding,
                reader,
                deadline: None,
                matched: 0,
            });
        }

        Ok(Self {
            caps: capabilities(),
            schema,
            participant: Some(participant),
            writers,
            readers,
            statuses: None,
            custom_transport,
            counted: Instant::now(),
            closed: false,
        })
    }

    /// Prepares a participant with a writer and a reader for each topic that wants them. `send`
    /// takes the name of a topic as destination, which may be left out if only one is published.
    pub fn open_topics(cfg: TopicsConfig) -> Result<Self> {
        for plan in &cfg.topics {
            cfg.schema.check_usable(&plan.type_name)?;
            let both = [&plan.publish, &plan.subscribe];
            if let Some(why) = both
                .into_iter()
                .flatten()
                .find_map(EndpointQos::contradiction)
            {
                return Err(Error::Config(format!(
                    "QoS of topic '{}': {why}",
                    plan.topic
                )));
            }
        }
        let domain = i32::from(cfg.domain);
        let (participant, custom_transport) = if let Some(network) = cfg.network {
            (loopback::create_participant(cfg.domain, network)?, true)
        } else if cfg.local_only {
            (
                loopback::create_participant(cfg.domain, DdsNetworkConfig::loopback())?,
                true,
            )
        } else {
            let created = DomainParticipantFactory::get_instance().create_participant(
                domain,
                QosKind::Default,
                NO_LISTENER,
                NO_STATUS,
            );
            (created.map_err(|e| failed("participant", e))?, false)
        };
        let (events, statuses) = mpsc::channel();
        // From here on dropping it deletes what was created.
        let mut transport = Self {
            caps: capabilities(),
            schema: cfg.schema,
            participant: Some(participant),
            writers: HashMap::new(),
            readers: Vec::new(),
            statuses: Some(statuses),
            custom_transport,
            counted: Instant::now(),
            closed: false,
        };
        let (writers, readers) = transport.create_entities(cfg.topics, &events)?;
        transport.writers = writers;
        transport.readers = readers;
        Ok(transport)
    }

    fn create_entities(
        &self,
        plans: Vec<TopicPlan>,
        events: &mpsc::Sender<Status>,
    ) -> Result<(HashMap<String, WriterEntry>, Vec<ReaderEntry>)> {
        let participant = self.participant.as_ref().ok_or(Error::Closed)?;
        let (mut writers, mut readers) = (HashMap::new(), Vec::new());
        let mut topics = HashMap::new();
        for plan in plans {
            let topic =
                get_or_create_topic(participant, &mut topics, &plan.topic, &plan.registered_type)?;
            let binding = EndpointBinding {
                name: plan.topic.clone(),
                topic: plan.topic.clone(),
                type_name: plan.type_name.clone(),
                qos: QosSpec::default(),
            };
            let watcher = |side| Watcher {
                topic: plan.topic.clone(),
                side,
                events: events.clone(),
            };
            // The reader first, so that it does not miss what its own writer sends.
            if let Some(qos) = &plan.subscribe {
                let mut group = SubscriberQos::default();
                group.partition.name.clone_from(&qos.partitions);
                let reader = participant
                    .create_subscriber(QosKind::Specific(group), NO_LISTENER, NO_STATUS)
                    .map_err(|e| failed("subscriber", e))?
                    .create_datareader::<RawCdr>(
                        &topic,
                        QosKind::Specific(reader_qos(qos)),
                        Some(watcher(Side::Subscribe)),
                        &[StatusKind::RequestedIncompatibleQos],
                    )
                    .map_err(|e| failed("data reader", e))?;
                readers.push(ReaderEntry {
                    binding: binding.clone(),
                    reader,
                    deadline: Deadline::watch(&plan.topic, Side::Subscribe, qos),
                    matched: 0,
                });
            }
            if let Some(qos) = &plan.publish {
                let mut group = PublisherQos::default();
                group.partition.name.clone_from(&qos.partitions);
                let writer = participant
                    .create_publisher(QosKind::Specific(group), NO_LISTENER, NO_STATUS)
                    .map_err(|e| failed("publisher", e))?
                    .create_datawriter::<RawCdr>(
                        &topic,
                        QosKind::Specific(writer_qos(qos)),
                        Some(watcher(Side::Publish)),
                        &[StatusKind::OfferedIncompatibleQos],
                    )
                    .map_err(|e| failed("data writer", e))?;
                let entry = WriterEntry {
                    binding,
                    writer,
                    deadline: Deadline::watch(&plan.topic, Side::Publish, qos),
                    matched: 0,
                };
                writers.insert(plan.topic, entry);
            }
        }
        Ok((writers, readers))
    }

    /// The next change in the number of matched peers. It is counted here because the listeners
    /// of `dust_dds` 0.13 add up the numbers and say nothing when a peer leaves.
    fn changed_peers(&mut self) -> Option<Status> {
        if self.statuses.is_none() || self.counted.elapsed() < COUNT_EVERY {
            return None;
        }
        let peers = |binding: &EndpointBinding, side, count: usize| Status::Peers {
            topic: binding.topic.clone(),
            side,
            count: u32::try_from(count).unwrap_or(u32::MAX),
        };
        for w in self.writers.values_mut() {
            let count = w.writer.get_matched_subscriptions().map_or(0, |m| m.len());
            if std::mem::replace(&mut w.matched, count) != count {
                return Some(peers(&w.binding, Side::Publish, count));
            }
        }
        for r in &mut self.readers {
            let count = r.reader.get_matched_publications().map_or(0, |m| m.len());
            if std::mem::replace(&mut r.matched, count) != count {
                return Some(peers(&r.binding, Side::Subscribe, count));
            }
        }
        self.counted = Instant::now();
        None
    }

    /// The writer that a message goes to.
    fn writer(&self, endpoint: &str, to: Option<&str>) -> Result<String> {
        if self.statuses.is_none() {
            return Ok(endpoint.to_owned());
        }
        if let Some(topic) = to {
            return if self.writers.contains_key(topic) {
                Ok(topic.to_owned())
            } else {
                Err(Error::Config(format!(
                    "this session does not publish topic '{topic}'"
                )))
            };
        }
        let mut topics = self.writers.keys();
        match (topics.next(), topics.next()) {
            (Some(only), None) => Ok(only.clone()),
            (None, _) => Err(Error::Config(
                "this session does not publish any topic".into(),
            )),
            _ => Err(Error::Config(
                "this session publishes several topics; name one with 'to'".into(),
            )),
        }
    }

    fn shutdown(&mut self) {
        self.writers.clear();
        self.readers.clear();
        if let Some(participant) = self.participant.take() {
            let _ = participant.delete_contained_entities();
            let _ = if self.custom_transport {
                loopback::factory().delete_participant(&participant)
            } else {
                DomainParticipantFactory::get_instance().delete_participant(&participant)
            };
        }
    }
}

impl Drop for RtpsTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn get_or_create_topic(
    participant: &DomainParticipant<StdRuntime>,
    topics: &mut HashMap<String, (String, TopicDescription<StdRuntime>)>,
    topic_name: &str,
    type_name: &str,
) -> Result<TopicDescription<StdRuntime>> {
    if let Some((existing_type, existing_topic)) = topics.get(topic_name) {
        if existing_type != type_name {
            return Err(Error::Config(format!(
                "RTPS topic '{topic_name}' already registered with type '{existing_type}', cannot reuse for '{type_name}'"
            )));
        }
        return Ok(existing_topic.clone());
    }
    let topic = participant
        .create_topic::<RawCdr>(
            topic_name,
            type_name,
            QosKind::Default,
            NO_LISTENER,
            NO_STATUS,
        )
        .map_err(|e| Error::Backend(format!("RTPS create_topic failed: {e:?}")))?;
    topics.insert(topic_name.to_owned(), (type_name.to_owned(), topic.clone()));
    Ok(topic)
}

fn build_publisher_qos(spec: &QosSpec) -> PublisherQos {
    let mut qos = PublisherQos::default();
    if !spec.partitions.is_empty() {
        qos.partition = PartitionQosPolicy {
            name: spec.partitions.clone(),
        };
    }
    qos
}

fn build_subscriber_qos(spec: &QosSpec) -> SubscriberQos {
    let mut qos = SubscriberQos::default();
    if !spec.partitions.is_empty() {
        qos.partition = PartitionQosPolicy {
            name: spec.partitions.clone(),
        };
    }
    qos
}

fn build_writer_qos(spec: &QosSpec) -> DataWriterQos {
    DataWriterQos {
        reliability: ReliabilityQosPolicy {
            kind: match spec.reliability {
                ReliabilityKind::BestEffort => ReliabilityQosPolicyKind::BestEffort,
                ReliabilityKind::Reliable => ReliabilityQosPolicyKind::Reliable,
            },
            max_blocking_time: DurationKind::Finite(DdsDuration::new(0, 100_000_000)),
        },
        durability: DurabilityQosPolicy {
            kind: match spec.durability {
                DurabilityKind::Volatile => DurabilityQosPolicyKind::Volatile,
                DurabilityKind::TransientLocal => DurabilityQosPolicyKind::TransientLocal,
                DurabilityKind::Transient => DurabilityQosPolicyKind::Transient,
                DurabilityKind::Persistent => DurabilityQosPolicyKind::Persistent,
            },
        },
        history: HistoryQosPolicy {
            kind: match spec.history {
                HistoryKind::KeepLast(depth) => HistoryQosPolicyKind::KeepLast(depth.max(1) as u32),
                HistoryKind::KeepAll => HistoryQosPolicyKind::KeepAll,
            },
        },
        ..Default::default()
    }
}

fn build_reader_qos(spec: &QosSpec) -> DataReaderQos {
    DataReaderQos {
        reliability: ReliabilityQosPolicy {
            kind: match spec.reliability {
                ReliabilityKind::BestEffort => ReliabilityQosPolicyKind::BestEffort,
                ReliabilityKind::Reliable => ReliabilityQosPolicyKind::Reliable,
            },
            max_blocking_time: DurationKind::Finite(DdsDuration::new(0, 100_000_000)),
        },
        durability: DurabilityQosPolicy {
            kind: match spec.durability {
                DurabilityKind::Volatile => DurabilityQosPolicyKind::Volatile,
                DurabilityKind::TransientLocal => DurabilityQosPolicyKind::TransientLocal,
                DurabilityKind::Transient => DurabilityQosPolicyKind::Transient,
                DurabilityKind::Persistent => DurabilityQosPolicyKind::Persistent,
            },
        },
        history: HistoryQosPolicy {
            kind: match spec.history {
                HistoryKind::KeepLast(depth) => HistoryQosPolicyKind::KeepLast(depth.max(1) as u32),
                HistoryKind::KeepAll => HistoryQosPolicyKind::KeepAll,
            },
        },
        ..Default::default()
    }
}

fn duration(nanos: u64) -> DdsDuration {
    let seconds = i32::try_from(nanos / 1_000_000_000).unwrap_or(i32::MAX);
    DdsDuration::new(seconds, (nanos % 1_000_000_000) as u32)
}

fn period(nanos: Option<u64>) -> DurationKind {
    nanos.map_or(DurationKind::Infinite, |n| {
        DurationKind::Finite(duration(n))
    })
}

fn length(limit: Option<u32>) -> Length {
    limit.map_or(Length::Unlimited, Length::Limited)
}

fn resource_limits(qos: &EndpointQos) -> ResourceLimitsQosPolicy {
    ResourceLimitsQosPolicy {
        max_samples: length(qos.max_samples),
        max_instances: length(qos.max_instances),
        // All samples are one instance, and DDS wants this one not to exceed the total.
        max_samples_per_instance: length(qos.max_samples_per_instance.or(qos.max_samples)),
    }
}

fn ownership(qos: &EndpointQos) -> OwnershipQosPolicy {
    OwnershipQosPolicy {
        kind: if qos.exclusive_ownership {
            OwnershipQosPolicyKind::Exclusive
        } else {
            OwnershipQosPolicyKind::Shared
        },
    }
}

fn destination_order(qos: &EndpointQos) -> DestinationOrderQosPolicy {
    DestinationOrderQosPolicy {
        kind: if qos.by_source_timestamp {
            DestinationOrderQosPolicyKind::BySourceTimestamp
        } else {
            DestinationOrderQosPolicyKind::ByReceptionTimestamp
        },
    }
}

/// The three policies that sessions by name have too.
fn basics(qos: &EndpointQos) -> QosSpec {
    QosSpec {
        reliability: qos.reliability,
        durability: qos.durability,
        history: qos.history,
        partitions: Vec::new(),
    }
}

fn writer_qos(qos: &EndpointQos) -> DataWriterQos {
    DataWriterQos {
        deadline: DeadlineQosPolicy {
            period: period(qos.deadline_ns),
        },
        lifespan: LifespanQosPolicy {
            duration: period(qos.lifespan_ns),
        },
        ownership: ownership(qos),
        ownership_strength: OwnershipStrengthQosPolicy {
            value: qos.ownership_strength,
        },
        destination_order: destination_order(qos),
        resource_limits: resource_limits(qos),
        ..build_writer_qos(&basics(qos))
    }
}

fn reader_qos(qos: &EndpointQos) -> DataReaderQos {
    DataReaderQos {
        deadline: DeadlineQosPolicy {
            period: period(qos.deadline_ns),
        },
        ownership: ownership(qos),
        destination_order: destination_order(qos),
        time_based_filter: TimeBasedFilterQosPolicy {
            minimum_separation: DurationKind::Finite(duration(qos.minimum_separation_ns)),
        },
        resource_limits: resource_limits(qos),
        ..build_reader_qos(&basics(qos))
    }
}

fn describe(topic: &str, info: &DdsSampleInfo) -> SampleInfo {
    let writer: &[u8; 16] = info.publication_handle.as_ref();
    SampleInfo {
        topic: topic.to_owned(),
        writer: Some(writer.iter().map(|b| format!("{b:02x}")).collect()),
        instance_state: match info.instance_state {
            InstanceStateKind::Alive => InstanceState::Alive,
            InstanceStateKind::NotAliveDisposed => InstanceState::Disposed,
            InstanceStateKind::NotAliveNoWriters => InstanceState::NoWriters,
        },
    }
}

fn dds_time_to_source_time(ts: Option<Time>) -> Option<SourceTime> {
    let t = ts?;
    let secs = i64::from(t.sec());
    let nanosec = i64::from(t.nanosec());
    if secs < 0 {
        return None;
    }
    Some(SourceTime {
        domain: TimeDomain::SourceWallClock,
        nanos: secs.saturating_mul(1_000_000_000).saturating_add(nanosec),
    })
}

/// Only plain CDR (XCDR1, final types) is decoded. XCDR2 and parameter-list encodings lay data
/// out differently, so reading them as XCDR1 would produce wrong values without any error.
fn unsupported_representation(representation: u16) -> Option<&'static str> {
    match representation {
        0x0000 | 0x0001 => None,
        0x0002 | 0x0003 => Some("parameter-list CDR (mutable type)"),
        _ => Some("XCDR2"),
    }
}

/// One received sample as an event: the decoded message, or a warning saying why not.
fn sample_event(
    schema: &DdsXmlSchema,
    binding: &EndpointBinding,
    raw: &RawCdr,
    source_timestamp: Option<Time>,
) -> Event {
    if let Some(kind) = unsupported_representation(raw.representation) {
        return Event::Status(Status::Warning(format!(
            "{}: sample dropped: {kind} encoding (0x{:04x}) is not supported",
            binding.topic, raw.representation
        )));
    }
    match decode_cdr(schema, &binding.type_name, &raw.bytes, raw.little_endian) {
        Ok(decoded) => Event::Message(Message {
            endpoint: binding.name.clone(),
            payload: Payload::Structured(decoded),
            peer: Some(format!("rtps://{}", binding.topic)),
            received_at: SystemTime::now(),
            source_time: dds_time_to_source_time(source_timestamp),
            sample: None,
        }),
        Err(e) => Event::Status(Status::Warning(format!(
            "{}: sample dropped: {e}",
            binding.topic
        ))),
    }
}

impl Transport for RtpsTransport {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn send(&mut self, endpoint: &str, payload: &Payload, to: Option<&str>) -> Result<()> {
        if self.closed {
            return Err(Error::Closed);
        }
        let name = self.writer(endpoint, to)?;
        let entry = self
            .writers
            .get_mut(&name)
            .ok_or(Error::UnknownEndpoint(name))?;
        let cdr_bytes = match payload {
            Payload::Structured(json) => {
                if self.statuses.is_some() {
                    check_value(&self.schema, &entry.binding.type_name, json)?;
                }
                encode_cdr_le(&self.schema, &entry.binding.type_name, json)?
            }
            Payload::Bytes(raw) => raw.clone(),
        };
        entry
            .writer
            .write(
                &RawCdr {
                    bytes: cdr_bytes,
                    little_endian: true,
                    representation: 0x0001,
                },
                None,
            )
            .map_err(|e| Error::Backend(format!("RTPS write failed: {e:?}")))?;
        if let Some(deadline) = &mut entry.deadline {
            deadline.sample();
        }
        Ok(())
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if self.closed {
            return Err(Error::Closed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.statuses.as_ref().and_then(|s| s.try_recv().ok());
            if let Some(status) = status.or_else(|| self.changed_peers()) {
                return Ok(Some(Event::Status(status)));
            }
            let writers = self.writers.values_mut().map(|w| &mut w.deadline);
            let readers = self.readers.iter_mut().map(|r| &mut r.deadline);
            let mut missed = writers.chain(readers).flatten();
            if let Some(event) = missed.find_map(Deadline::missed) {
                return Ok(Some(event));
            }
            for r in &mut self.readers {
                match r.reader.take_next_sample() {
                    Ok(sample) => {
                        let info = sample.sample_info();
                        if !info.valid_data {
                            continue;
                        }
                        // A sample that cannot be read is reported and skipped: one bad
                        // message from a peer must not end the session.
                        if let Some(deadline) = &mut r.deadline {
                            deadline.sample();
                        }
                        let mut event = match sample.data() {
                            Ok(raw) => {
                                sample_event(&self.schema, &r.binding, &raw, info.source_timestamp)
                            }
                            Err(e) => Event::Status(Status::Warning(format!(
                                "{}: sample dropped: undecodable data ({e:?})",
                                r.binding.topic
                            ))),
                        };
                        if let (Event::Message(message), true) =
                            (&mut event, self.statuses.is_some())
                        {
                            message.sample = Some(describe(&r.binding.topic, &info));
                        }
                        return Ok(Some(event));
                    }
                    Err(DdsError::NoData) => {}
                    Err(e) => {
                        return Err(Error::Backend(format!("RTPS read failed: {e:?}")));
                    }
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1).min(deadline - Instant::now()));
        }
    }

    fn close(&mut self) -> Result<()> {
        self.closed = true;
        self.shutdown();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml_schema::DdsXmlSchema;

    fn fixture() -> (DdsXmlSchema, EndpointBinding) {
        let schema = DdsXmlSchema::parse_str(
            r#"<dds><types><struct name="T">
                <member name="seq" type="uint32"/><member name="temp" type="float64"/>
            </struct></types></dds>"#,
        )
        .unwrap();
        let binding = EndpointBinding {
            name: "S::R".into(),
            topic: "Topic".into(),
            type_name: "T".into(),
            qos: QosSpec::default(),
        };
        (schema, binding)
    }

    fn raw(bytes: Vec<u8>, representation: u16) -> RawCdr {
        RawCdr {
            bytes,
            little_endian: true,
            representation,
        }
    }

    #[test]
    fn an_undecodable_sample_is_a_warning_and_the_next_one_still_decodes() {
        let (schema, binding) = fixture();
        for bad in [vec![], vec![1, 2], vec![1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]] {
            match sample_event(&schema, &binding, &raw(bad, 1), None) {
                Event::Status(Status::Warning(w)) => assert!(w.contains("sample dropped"), "{w}"),
                other => panic!("expected a warning, got {other:?}"),
            }
        }
        let good =
            encode_cdr_le(&schema, "T", &serde_json::json!({"seq": 5, "temp": 1.5})).unwrap();
        match sample_event(&schema, &binding, &raw(good, 1), None) {
            Event::Message(m) => assert_eq!(
                m.payload,
                Payload::Structured(serde_json::json!({"seq": 5, "temp": 1.5}))
            ),
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn xcdr2_and_parameter_list_samples_are_reported_not_misread() {
        let (schema, binding) = fixture();
        let good =
            encode_cdr_le(&schema, "T", &serde_json::json!({"seq": 5, "temp": 1.5})).unwrap();
        for representation in [0x0002, 0x0003, 0x0006, 0x0007, 0x0008, 0x0009] {
            match sample_event(&schema, &binding, &raw(good.clone(), representation), None) {
                Event::Status(Status::Warning(w)) => assert!(w.contains("not supported"), "{w}"),
                other => panic!("0x{representation:04x}: expected a warning, got {other:?}"),
            }
        }
    }
}
