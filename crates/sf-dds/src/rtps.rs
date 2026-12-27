//! Pure-Rust standard DDSI-RTPS (UDPv4) transport backed by `dust_dds`.
//!
//! Works without any commercial SDK or C/C++ native library (100% pure Rust, `#![forbid(unsafe_code)]`)
//! and interoperates with standard DDSI-RTPS peers (RTI Connext, Fast DDS, Cyclone DDS, OpenDDS)
//! using OMG CDR encapsulation (`CDR_LE` / `CDR_BE`) and standard Reliability, Durability,
//! History, and Partition QoS policies parsed from RTI/OMG XML.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use dust_dds::domain::domain_participant::DomainParticipant;
use dust_dds::domain::domain_participant_factory::DomainParticipantFactory;
use dust_dds::infrastructure::error::{DdsError, DdsResult};
use dust_dds::infrastructure::qos::{
    DataReaderQos, DataWriterQos, PublisherQos, QosKind, SubscriberQos,
};
use dust_dds::infrastructure::qos_policy::{
    DurabilityQosPolicy, DurabilityQosPolicyKind, HistoryQosPolicy, HistoryQosPolicyKind,
    PartitionQosPolicy, ReliabilityQosPolicy, ReliabilityQosPolicyKind,
};
use dust_dds::infrastructure::status::NO_STATUS;
use dust_dds::infrastructure::time::{Duration as DdsDuration, DurationKind, Time};
use dust_dds::infrastructure::type_support::{DdsDeserialize, DdsSerialize, TypeSupport};
use dust_dds::listener::NO_LISTENER;
use dust_dds::publication::data_writer::DataWriter;
use dust_dds::std_runtime::StdRuntime;
use dust_dds::subscription::data_reader::DataReader;
use dust_dds::topic_definition::topic_description::TopicDescription;
use dust_dds::xtypes::dynamic_type::{
    DynamicType, DynamicTypeMember, ExtensibilityKind, ObjectName, TypeDescriptor,
};
use dust_dds::xtypes::error::XTypesError;
use dust_dds::xtypes::type_object::{TypeKind, TK_STRUCTURE};
use sf_core::{
    Capabilities, Error, Event, Message, Payload, Result, SourceTime, TimeDomain, Transport,
};

use crate::cdr::{decode_cdr, encode_cdr_le, CDR_LE_HEADER};
use crate::xml_schema::{
    DdsXmlSchema, DurabilityKind, EndpointBinding, HistoryKind, QosSpec, ReliabilityKind,
};
use crate::{capabilities, DdsConfig};

/// Dynamic no-key CDR payload carrying raw CDR bytes (without the 4-byte RTPS encapsulation header).
#[derive(Debug, Clone)]
struct RawCdr {
    bytes: Vec<u8>,
    little_endian: bool,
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
        let little_endian = match [serialized_data[0], serialized_data[1]] {
            [0x00, 0x01] | [0x00, 0x03] | [0x00, 0x07] | [0x00, 0x09] => true,
            [0x00, 0x00] | [0x00, 0x02] | [0x00, 0x06] | [0x00, 0x08] => false,
            _ => return Err(DdsError::BadParameter),
        };
        Ok(Self {
            bytes: serialized_data[4..].to_vec(),
            little_endian,
        })
    }
}

struct WriterEntry {
    binding: EndpointBinding,
    writer: DataWriter<StdRuntime, RawCdr>,
}

struct ReaderEntry {
    binding: EndpointBinding,
    reader: DataReader<StdRuntime, RawCdr>,
}

pub struct RtpsTransport {
    caps: Capabilities,
    schema: DdsXmlSchema,
    participant: Option<DomainParticipant<StdRuntime>>,
    writers: HashMap<String, WriterEntry>,
    readers: Vec<ReaderEntry>,
    closed: bool,
}

impl RtpsTransport {
    pub fn open(cfg: DdsConfig) -> Result<Self> {
        let schema = DdsXmlSchema::parse_file(&crate::resolve_xml_path(&cfg.xml_path)?)?;

        let factory = DomainParticipantFactory::get_instance();
        let participant = factory
            .create_participant(
                i32::from(schema.domain_id),
                QosKind::Default,
                NO_LISTENER,
                NO_STATUS,
            )
            .map_err(|e| Error::Backend(format!("RTPS create_participant failed: {e:?}")))?;

        let mut topics: HashMap<String, (String, TopicDescription<StdRuntime>)> = HashMap::new();

        let mut writers = HashMap::new();
        for wname in &cfg.writers {
            let binding = schema.resolve_writer(wname);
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
            writers.insert(wname.clone(), WriterEntry { binding, writer });
        }

        let mut readers = Vec::new();
        for rname in &cfg.readers {
            let binding = schema.resolve_reader(rname);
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
            readers.push(ReaderEntry { binding, reader });
        }

        Ok(Self {
            caps: capabilities(),
            schema,
            participant: Some(participant),
            writers,
            readers,
            closed: false,
        })
    }

    fn shutdown(&mut self) {
        self.writers.clear();
        self.readers.clear();
        if let Some(participant) = self.participant.take() {
            let _ = participant.delete_contained_entities();
            let _ = DomainParticipantFactory::get_instance().delete_participant(&participant);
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

impl Transport for RtpsTransport {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn send(&mut self, endpoint: &str, payload: &Payload, _to: Option<&str>) -> Result<()> {
        if self.closed {
            return Err(Error::Closed);
        }
        let entry = self
            .writers
            .get(endpoint)
            .ok_or_else(|| Error::UnknownEndpoint(endpoint.to_owned()))?;
        let cdr_bytes = match payload {
            Payload::Structured(json) => {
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
                },
                None,
            )
            .map_err(|e| Error::Backend(format!("RTPS write failed: {e:?}")))?;
        Ok(())
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if self.closed {
            return Err(Error::Closed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            for r in &self.readers {
                match r.reader.take_next_sample() {
                    Ok(sample) => {
                        let info = sample.sample_info();
                        if !info.valid_data {
                            continue;
                        }
                        let raw = sample
                            .data()
                            .map_err(|e| Error::Backend(format!("RTPS sample decode: {e:?}")))?;
                        let decoded = decode_cdr(
                            &self.schema,
                            &r.binding.type_name,
                            &raw.bytes,
                            raw.little_endian,
                        )?;
                        let peer = format!("rtps://{}", r.binding.topic);
                        return Ok(Some(Event::Message(Message {
                            endpoint: r.binding.name.clone(),
                            payload: Payload::Structured(decoded),
                            peer: Some(peer),
                            received_at: SystemTime::now(),
                            source_time: dds_time_to_source_time(info.source_timestamp),
                        })));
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
            std::thread::sleep(Duration::from_millis(5).min(deadline - Instant::now()));
        }
    }

    fn close(&mut self) -> Result<()> {
        self.closed = true;
        self.shutdown();
        Ok(())
    }
}
