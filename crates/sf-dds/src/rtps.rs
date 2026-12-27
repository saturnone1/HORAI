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
    Capabilities, Error, Event, Message, Payload, Result, SourceTime, Status, TimeDomain, Transport,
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

        let factory = DomainParticipantFactory::get_instance();
        let participant = factory
            .create_participant(
                i32::from(domain_id),
                QosKind::Default,
                NO_LISTENER,
                NO_STATUS,
            )
            .map_err(|e| Error::Backend(format!("RTPS create_participant failed: {e:?}")))?;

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
            writers.insert(wname, WriterEntry { binding, writer });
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
                    representation: 0x0001,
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
                        // A sample that cannot be read is reported and skipped: one bad
                        // message from a peer must not end the session.
                        let event = match sample.data() {
                            Ok(raw) => {
                                sample_event(&self.schema, &r.binding, &raw, info.source_timestamp)
                            }
                            Err(e) => Event::Status(Status::Warning(format!(
                                "{}: sample dropped: undecodable data ({e:?})",
                                r.binding.topic
                            ))),
                        };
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
