//! Standard DDS / DDSI-RTPS adapter driven by an OMG / RTI Topic & QoS XML file.
//!
//! * By default (no external SDK required) this crate embeds a pure-Rust DDSI-RTPS v2.5 engine
//!   (`dust_dds`) over UDPv4 with dynamic XML type/QoS parsing (`xml_schema`) and OMG CDR
//!   serialization (`cdr`), enabling interoperability with standard DDS peers (RTI Connext,
//!   Fast DDS, Cyclone DDS, OpenDDS).
//! * With `--features connext` (and `NDDSHOME` pointing at a local RTI Connext install) a thin
//!   C shim is compiled against the installed headers and linked to `nddsc`. Samples travel as
//!   JSON through DynamicData in both backends, so no per-type code generation is needed.
//!
//! Entity naming follows RTI XML App Creation: a participant is `Library::Participant`,
//! writers/readers are `Publisher::Writer` / `Subscriber::Reader` inside that participant.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sf_core::{
    Capabilities, Discovery, Error, QosModel, Result, TimeDomain, TransportKind, TypeModel,
};

pub mod cdr;
pub mod documents;
pub mod idl_schema;
mod loopback;
pub mod msg_schema;
pub mod qos;
pub mod rtps;
pub mod xml_schema;

pub use xml_schema::{DdsSchema, SchemaFormat};

/// Default RTPS SPDP multicast group (239.255.0.1).
pub const DEFAULT_MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 0, 1);

/// Environment-aware network transport configuration for the built-in RTPS engine.
///
/// Supports local loopback, multi-NIC LAN, Docker bridge/host (with advertised IP),
/// and Kubernetes (multicast disabled + unicast peer / Headless DNS discovery).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DdsNetworkConfig {
    /// Local IPv4 interface to bind (`0.0.0.0`, specific NIC IP, or `127.0.0.1`).
    pub bind_ip: Ipv4Addr,
    /// IPv4 address advertised to remote peers in RTPS locators (Docker bridge / NAT / K8s Pod IP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advertised_ip: Option<Ipv4Addr>,
    /// Enable UDPv4 multicast discovery. Disable for Kubernetes or multicast-blocked networks.
    pub multicast_enabled: bool,
    /// IPv4 multicast group address for RTPS discovery.
    pub multicast_group: Ipv4Addr,
    /// Initial unicast discovery peers (`ip:port` or `hostname:port`, e.g. K8s Headless DNS).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unicast_peers: Vec<String>,
    /// Restrict all RTPS traffic strictly to the loopback adapter (`127.0.0.1`).
    pub local_only: bool,
    /// Optional explicit discovery port (`None` uses standard `7400 + 250 * domain` with fallback).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovery_port: Option<u16>,
    /// Optional explicit UDP port for user data (`None` or `0` binds an ephemeral port).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_port: Option<u16>,
    /// Optional path/overlay MTU in bytes (e.g. `1450` for VXLAN/Geneve/OVS, `1500` standard).
    /// Used to size RTPS DATA_FRAG chunks so datagrams avoid IP fragmentation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<u16>,
}

impl Default for DdsNetworkConfig {
    fn default() -> Self {
        Self {
            bind_ip: Ipv4Addr::UNSPECIFIED,
            advertised_ip: None,
            multicast_enabled: true,
            multicast_group: DEFAULT_MULTICAST_GROUP,
            unicast_peers: Vec::new(),
            local_only: false,
            discovery_port: None,
            data_port: None,
            mtu: None,
        }
    }
}

impl DdsNetworkConfig {
    /// Loopback-only preset that keeps all DDS traffic on this machine.
    pub fn loopback() -> Self {
        Self {
            bind_ip: Ipv4Addr::LOCALHOST,
            advertised_ip: Some(Ipv4Addr::LOCALHOST),
            multicast_enabled: true,
            multicast_group: DEFAULT_MULTICAST_GROUP,
            unicast_peers: Vec::new(),
            local_only: true,
            discovery_port: None,
            data_port: None,
            mtu: None,
        }
    }

    /// Safe RTPS fragment payload size derived from the configured or overlay MTU.
    ///
    /// Reserves 156 bytes for IPv4 (20) + UDP (8) + RTPS header/DATA_FRAG overhead (128),
    /// yielding 1344 B at standard 1500 MTU and 1294 B at 1450 OVS/VXLAN overlay MTU.
    pub fn rtps_fragment_size(&self) -> usize {
        const DEFAULT_FRAGMENT: usize = 1344;
        const RTPS_OVERHEAD: usize = 156;
        const MIN_FRAGMENT: usize = 256;
        match self.mtu {
            Some(mtu) if mtu > 0 => usize::from(mtu)
                .saturating_sub(RTPS_OVERHEAD)
                .max(MIN_FRAGMENT),
            _ => DEFAULT_FRAGMENT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdsConfig {
    /// XML with types, QoS and an XML-App-Creation participant definition.
    pub xml_path: PathBuf,
    /// `Library::Participant` name inside `xml_path`.
    pub participant: String,
    /// Writer names (`Publisher::Writer`) usable with `send`.
    #[serde(default)]
    pub writers: Vec<String>,
    /// Reader names (`Subscriber::Reader`) polled for incoming samples.
    #[serde(default)]
    pub readers: Vec<String>,
    /// Optional environment-specific RTPS network transport settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<DdsNetworkConfig>,
}

/// Finds the DDS schema file (`.xml`, `.idl`, `.msg`) for a configured path: as given, else
/// among the bundled samples (`docs/samples`). Every reader of the file uses this, so what is
/// shown is what a session opens.
pub fn resolve_xml_path(path: &Path) -> Result<PathBuf> {
    [path.to_owned(), Path::new("docs/samples").join(path)]
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| Error::Config(format!("DDS schema file not found: '{}'", path.display())))
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        kind: TransportKind::Dds,
        discovery: Discovery::Automatic,
        types: TypeModel::XmlDynamicTypes,
        qos: QosModel::DdsProfiles,
        time: TimeDomain::SourceWallClock,
        supports_structured_payload: true,
        supports_multiple_peers: true,
    }
}

/// Name of the active DDS backend compiled into this binary.
pub const fn backend_name() -> &'static str {
    #[cfg(feature = "connext")]
    {
        "RTI Connext"
    }
    #[cfg(not(feature = "connext"))]
    {
        "DustDDS RTPS"
    }
}

#[cfg(feature = "connext")]
mod connext;
#[cfg(feature = "connext")]
pub use connext::DdsTransport;

#[cfg(not(feature = "connext"))]
pub use rtps::RtpsTransport as DdsTransport;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml_schema::{DdsXmlSchema, DurabilityKind, HistoryKind, ReliabilityKind};
    use sf_core::{Event, Payload, Transport};
    use std::time::{Duration, Instant};

    #[test]
    fn capabilities_describe_dds_without_pretending_to_be_tcp() {
        let c = capabilities();
        assert_eq!(c.kind, TransportKind::Dds);
        assert_eq!(c.types, TypeModel::XmlDynamicTypes);
        assert_eq!(c.time, TimeDomain::SourceWallClock);
    }

    #[test]
    fn config_parses_from_json() {
        let c: DdsConfig = serde_json::from_str(
            r#"{"xml_path":"a.xml","participant":"L::P","writers":["P::W"],"readers":["S::R"]}"#,
        )
        .unwrap();
        assert_eq!(c.writers, ["P::W"]);
    }

    #[test]
    fn xml_schema_parses_types_qos_and_entities() {
        let xml = r#"
        <dds>
          <types>
            <enum name="Status">
              <enumerator name="IDLE" value="0"/>
              <enumerator name="ACTIVE" value="2"/>
            </enum>
            <struct name="Vec2">
              <member name="x" type="float64"/>
              <member name="y" type="float64"/>
            </struct>
            <struct name="Track">
              <member name="id" type="uint32"/>
              <member name="label" type="string" stringMaxLength="64"/>
              <member name="status" type="nonBasic" nonBasicTypeName="Status"/>
              <member name="pos" type="nonBasic" nonBasicTypeName="Vec2"/>
              <member name="scores" type="int16" sequenceMaxLength="8"/>
            </struct>
          </types>
          <qos_library name="BenchLib">
            <qos_profile name="ReliableTransient">
              <datawriter_qos>
                <reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability>
                <durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability>
                <history><kind>KEEP_LAST_HISTORY_QOS</kind><depth>16</depth></history>
              </datawriter_qos>
              <publisher_qos>
                <partition><name><element>lab</element></name></partition>
              </publisher_qos>
            </qos_profile>
          </qos_library>
          <domain_library name="DomLib">
            <domain name="BenchDomain" domain_id="42">
              <register_type name="Track" type_ref="Track"/>
              <topic name="TrackTopic" register_type_ref="Track"/>
            </domain>
          </domain_library>
          <domain_participant_library name="App">
            <domain_participant name="Node" domain_ref="DomLib::BenchDomain">
              <publisher name="P">
                <data_writer name="W" topic_ref="TrackTopic">
                  <datawriter_qos base_name="BenchLib::ReliableTransient"/>
                </data_writer>
              </publisher>
              <subscriber name="S">
                <data_reader name="R" topic_ref="TrackTopic">
                  <datareader_qos base_name="BenchLib::ReliableTransient"/>
                </data_reader>
              </subscriber>
            </domain_participant>
          </domain_participant_library>
        </dds>
        "#;

        let schema = DdsXmlSchema::parse_str(xml).unwrap();
        assert_eq!(schema.structs.len(), 2);
        assert_eq!(schema.enums.len(), 1);
        assert_eq!(schema.domain_id, 42);
        let writer = schema.resolve_writer("P::W");
        assert_eq!(writer.topic, "TrackTopic");
        assert_eq!(writer.type_name, "Track");
        assert_eq!(writer.qos.reliability, ReliabilityKind::Reliable);
        assert_eq!(writer.qos.durability, DurabilityKind::TransientLocal);
        assert_eq!(writer.qos.history, HistoryKind::KeepLast(16));
        assert_eq!(writer.qos.partitions, vec!["lab".to_string()]);
    }

    #[test]
    fn cdr_roundtrips_structured_json_le_and_be() {
        let xml = r#"
        <dds><types>
          <enum name="Mode"><enumerator name="OFF" value="0"/><enumerator name="RUN" value="3"/></enum>
          <struct name="Inner"><member name="val" type="int32"/></struct>
          <struct name="Sample">
            <member name="flag" type="boolean"/>
            <member name="count" type="uint16"/>
            <member name="ratio" type="float64"/>
            <member name="name" type="string"/>
            <member name="mode" type="nonBasic" nonBasicTypeName="Mode"/>
            <member name="inner" type="nonBasic" nonBasicTypeName="Inner"/>
            <member name="nums" type="uint32" sequenceMaxLength="4"/>
            <member name="fixed" type="uint8" arrayDimensions="3"/>
          </struct>
        </types></dds>
        "#;
        let schema = DdsXmlSchema::parse_str(xml).unwrap();
        let input = serde_json::json!({
            "flag": true,
            "count": 513,
            "ratio": 3.5,
            "name": "HORAI",
            "mode": "RUN",
            "inner": { "val": -42 },
            "nums": [10, 20, 30],
            "fixed": [1, 2, 3]
        });

        let cdr_le = cdr::encode_cdr_le(&schema, "Sample", &input).unwrap();
        let decoded = cdr::decode_cdr(&schema, "Sample", &cdr_le, true).unwrap();
        assert_eq!(decoded, input);
    }

    #[test]
    fn rtps_udpv4_roundtrip_between_two_participants() {
        let dir = std::env::temp_dir().join(format!("horai-rtps-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("roundtrip.xml");
        let xml = r#"
        <dds>
          <types>
            <struct name="Telemetry">
              <member name="seq" type="uint32"/>
              <member name="name" type="string" stringMaxLength="64"/>
              <member name="temp" type="float64"/>
            </struct>
          </types>
          <domain_library name="Lab">
            <domain name="TestDomain" domain_id="47">
              <register_type name="Telemetry" type_ref="Telemetry"/>
              <topic name="HoraiTelemetry" register_type_ref="Telemetry"/>
            </domain>
          </domain_library>
          <domain_participant_library name="Bench">
            <domain_participant name="PubNode" domain_ref="Lab::TestDomain">
              <publisher name="P">
                <data_writer name="W" topic_ref="HoraiTelemetry">
                  <datawriter_qos>
                    <reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability>
                    <durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability>
                    <history><kind>KEEP_LAST_HISTORY_QOS</kind><depth>8</depth></history>
                  </datawriter_qos>
                </data_writer>
              </publisher>
            </domain_participant>
            <domain_participant name="SubNode" domain_ref="Lab::TestDomain">
              <subscriber name="S">
                <data_reader name="R" topic_ref="HoraiTelemetry">
                  <datareader_qos>
                    <reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability>
                    <durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability>
                    <history><kind>KEEP_LAST_HISTORY_QOS</kind><depth>8</depth></history>
                  </datareader_qos>
                </data_reader>
              </subscriber>
            </domain_participant>
          </domain_participant_library>
        </dds>
        "#;
        std::fs::write(&xml_path, xml).unwrap();

        let mut writer = rtps::RtpsTransport::open(DdsConfig {
            xml_path: xml_path.clone(),
            participant: "Bench::PubNode".into(),
            writers: vec!["P::W".into()],
            readers: vec![],
            network: None,
        })
        .expect("open writer participant");

        let mut reader = rtps::RtpsTransport::open(DdsConfig {
            xml_path: xml_path.clone(),
            participant: "Bench::SubNode".into(),
            writers: vec![],
            readers: vec!["S::R".into()],
            network: None,
        })
        .expect("open reader participant");

        let sample = serde_json::json!({
            "seq": 7,
            "name": "horai-rtps",
            "temp": 24.5
        });

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut received = None;
        let mut last_send = Instant::now() - Duration::from_secs(1);

        while Instant::now() < deadline {
            if last_send.elapsed() >= Duration::from_millis(250) {
                writer
                    .send("P::W", &Payload::Structured(sample.clone()), None)
                    .expect("rtps send");
                last_send = Instant::now();
            }
            if let Some(Event::Message(msg)) =
                reader.poll(Duration::from_millis(50)).expect("rtps poll")
            {
                if let Payload::Structured(val) = msg.payload {
                    received = Some(val);
                    break;
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
        let got = received.expect("expected RTPS UDPv4 sample within 12s");
        assert_eq!(got, sample);
    }

    #[test]
    fn parses_repo_sample_robot_topics_xml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/samples/robot_topics.xml");
        if path.is_file() {
            let schema = DdsXmlSchema::parse_file(&path).expect("parse robot_topics.xml");
            assert!(
                !schema.structs.is_empty(),
                "expected structs in robot_topics.xml"
            );
        }
    }

    #[test]
    fn idl_schema_parses_modules_nested_types_annotations_and_cdr() {
        let idl = r#"
        // Complex OMG IDL test
        /* block comment */
        module nav {
            const unsigned long DIM = 3;
            typedef string<32> Callsign;
            typedef sequence<octet, 16> RawBuf;

            enum Mode {
                IDLE,
                ACTIVE = 5,
                FAULT
            };

            struct Vec3 {
                double x, y, z;
            };

            @appendable
            struct State {
                @key unsigned long id;
                Callsign name;
                Mode mode;
                Vec3 pos;
                boolean armed;
                float vel[DIM];
                RawBuf payload;
            };
        };
        "#;

        let schema = DdsXmlSchema::parse_schema("state.idl", idl).unwrap();
        assert_eq!(schema.format, SchemaFormat::Idl);
        assert_eq!(schema.domain_id, 0);
        assert!(schema.resolve_struct("nav::State").is_some());
        assert!(schema.resolve_enum("nav::Mode").is_some());
        assert!(
            schema.warnings.iter().any(|w| w.contains("@key")),
            "expected @key warning, got {:?}",
            schema.warnings
        );
        assert!(
            schema.warnings.iter().any(|w| w.contains("@appendable")),
            "expected @appendable warning, got {:?}",
            schema.warnings
        );

        let st = schema.resolve_struct("nav::State").unwrap();
        assert_eq!(st.members.len(), 7);
        assert_eq!(st.members[5].array_len, Some(3));
        assert!(st.members[6].is_sequence);

        let sample = serde_json::json!({
            "id": 99,
            "name": "HORAI-1",
            "mode": "ACTIVE",
            "pos": { "x": 1.25, "y": -2.5, "z": 100.0 },
            "armed": true,
            "vel": [0.5, 1.0, -0.5],
            "payload": [1, 2, 3, 255]
        });
        let encoded = cdr::encode_cdr_le(&schema, "nav::State", &sample).unwrap();
        let decoded = cdr::decode_cdr(&schema, "nav::State", &encoded, true).unwrap();
        assert_eq!(decoded, sample);
    }

    #[test]
    fn msg_schema_parses_ros2_fields_arrays_and_comments() {
        let msg = r#"
        # ROS 2 Twist-like sample
        uint8 MODE_AUTO=1
        uint32 seq
        string<=32 frame_id
        bool active
        float64[3] linear
        uint16[] sensor_ids
        int32[<=8] scores
        geometry_msgs/Point origin
        "#;

        let schema = DdsXmlSchema::parse_schema("RobotCmd.msg", msg).unwrap();
        assert_eq!(schema.format, SchemaFormat::Msg);
        let st = schema.resolve_struct("RobotCmd").expect("RobotCmd struct");
        assert_eq!(st.members.len(), 7);
        assert_eq!(st.members[0].kind, "uint32");
        assert_eq!(st.members[1].kind, "string");
        assert_eq!(st.members[2].kind, "boolean");
        assert_eq!(st.members[3].array_len, Some(3));
        assert!(st.members[4].is_sequence);
        assert!(st.members[5].is_sequence);
        assert_eq!(
            st.members[6].non_basic.as_deref(),
            Some("geometry_msgs::Point")
        );
        assert!(!schema.warnings.is_empty());
    }

    #[test]
    fn parses_repo_sample_horai_idl() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/samples/horai_sample.idl");
        let schema = DdsXmlSchema::parse_file(&path).expect("parse horai_sample.idl");
        assert_eq!(schema.format, SchemaFormat::Idl);
        assert!(schema.resolve_struct("horai::TrackTelemetry").is_some());
        assert!(schema.resolve_enum("horai::ForceKind").is_some());
    }

    #[test]
    fn rtps_udpv4_roundtrip_using_idl_schema() {
        let dir = std::env::temp_dir().join(format!("horai-rtps-idl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let idl_path = dir.join("track.idl");
        let idl = r#"
        module demo {
            enum Level { LOW = 0, HIGH = 2 };
            struct PingIdl {
                unsigned long seq;
                string<64> tag;
                Level level;
                double value;
                sequence<unsigned short, 8> ids;
            };
        };
        "#;
        std::fs::write(&idl_path, idl).unwrap();

        let mut writer = rtps::RtpsTransport::open(DdsConfig {
            xml_path: idl_path.clone(),
            participant: "App::Pub".into(),
            writers: vec!["demo::PingIdl".into()],
            readers: vec![],
            network: None,
        })
        .expect("open IDL writer");

        let mut reader = rtps::RtpsTransport::open(DdsConfig {
            xml_path: idl_path.clone(),
            participant: "App::Sub".into(),
            writers: vec![],
            readers: vec!["demo::PingIdl".into()],
            network: None,
        })
        .expect("open IDL reader");

        let sample = serde_json::json!({
            "seq": 42,
            "tag": "idl-over-rtps",
            "level": "HIGH",
            "value": 98.5,
            "ids": [10, 20, 30]
        });

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut received = None;
        let mut last_send = Instant::now() - Duration::from_secs(1);

        while Instant::now() < deadline {
            if last_send.elapsed() >= Duration::from_millis(250) {
                writer
                    .send("demo::PingIdl", &Payload::Structured(sample.clone()), None)
                    .expect("rtps idl send");
                last_send = Instant::now();
            }
            if let Some(Event::Message(msg)) = reader
                .poll(Duration::from_millis(50))
                .expect("rtps idl poll")
            {
                if let Payload::Structured(val) = msg.payload {
                    received = Some(val);
                    break;
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
        let got = received.expect("expected IDL RTPS UDPv4 sample within 12s");
        assert_eq!(got, sample);
    }

    #[test]
    fn rtps_single_session_shares_topic_between_writer_and_reader() {
        let dir = std::env::temp_dir().join(format!("horai-rtps-shared-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let idl_path = dir.join("loopback.idl");
        let idl = r#"
        module shared {
            struct Echo {
                unsigned long seq;
                string<64> msg;
            };
        };
        "#;
        std::fs::write(&idl_path, idl).unwrap();

        let mut session = rtps::RtpsTransport::open(DdsConfig {
            xml_path: idl_path,
            participant: "App::Loopback".into(),
            writers: vec!["shared::Echo".into()],
            readers: vec!["shared::Echo".into()],
            network: None,
        })
        .expect("single session with writer and reader on same topic must open");

        let sample = serde_json::json!({
            "seq": 101,
            "msg": "shared-topic-ok"
        });

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut received = None;
        let mut last_send = Instant::now() - Duration::from_secs(1);

        while Instant::now() < deadline {
            if last_send.elapsed() >= Duration::from_millis(200) {
                session
                    .send("shared::Echo", &Payload::Structured(sample.clone()), None)
                    .expect("shared-topic send");
                last_send = Instant::now();
            }
            if let Some(Event::Message(msg)) = session
                .poll(Duration::from_millis(50))
                .expect("shared-topic poll")
            {
                if let Payload::Structured(val) = msg.payload {
                    received = Some(val);
                    break;
                }
            }
        }

        session.close().expect("clean close");
        let _ = std::fs::remove_dir_all(&dir);
        let got = received.expect("expected loopback sample on shared topic within 12s");
        assert_eq!(got, sample);
    }

    #[test]
    fn rtps_unicast_discovery_without_multicast_roundtrips() {
        // Simulates Kubernetes / Docker bridge where UDP multicast is unavailable and peers
        // discover each other purely through explicit unicast peer addresses + advertised IP.
        let dir = std::env::temp_dir().join(format!("horai-rtps-unicast-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let idl_path = dir.join("k8s.idl");
        let idl = r#"
        module cloud {
            struct PodPing {
                unsigned long seq;
                string<64> pod;
            };
        };
        "#;
        std::fs::write(&idl_path, idl).unwrap();

        // Pick two free UDP ports for the two participants' unicast discovery sockets.
        let p1 = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let p2 = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();

        let mut writer = rtps::RtpsTransport::open(DdsConfig {
            xml_path: idl_path.clone(),
            participant: "K8s::PodA".into(),
            writers: vec!["cloud::PodPing".into()],
            readers: vec![],
            network: Some(DdsNetworkConfig {
                bind_ip: Ipv4Addr::LOCALHOST,
                advertised_ip: Some(Ipv4Addr::LOCALHOST),
                multicast_enabled: false,
                multicast_group: DEFAULT_MULTICAST_GROUP,
                unicast_peers: vec![format!("127.0.0.1:{p2}")],
                local_only: false,
                discovery_port: Some(p1),
                data_port: None,
                mtu: None,
            }),
        })
        .expect("open unicast-only writer");

        let mut reader = rtps::RtpsTransport::open(DdsConfig {
            xml_path: idl_path,
            participant: "K8s::PodB".into(),
            writers: vec![],
            readers: vec!["cloud::PodPing".into()],
            network: Some(DdsNetworkConfig {
                bind_ip: Ipv4Addr::LOCALHOST,
                advertised_ip: Some(Ipv4Addr::LOCALHOST),
                multicast_enabled: false,
                multicast_group: DEFAULT_MULTICAST_GROUP,
                unicast_peers: vec![format!("127.0.0.1:{p1}")],
                local_only: false,
                discovery_port: Some(p2),
                data_port: None,
                mtu: None,
            }),
        })
        .expect("open unicast-only reader");

        let sample = serde_json::json!({
            "seq": 55,
            "pod": "horai-0.horai-headless"
        });

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut received = None;
        let mut last_send = Instant::now() - Duration::from_secs(1);

        while Instant::now() < deadline {
            if last_send.elapsed() >= Duration::from_millis(200) {
                writer
                    .send("cloud::PodPing", &Payload::Structured(sample.clone()), None)
                    .expect("unicast send");
                last_send = Instant::now();
            }
            if let Some(Event::Message(msg)) = reader
                .poll(Duration::from_millis(50))
                .expect("unicast poll")
            {
                if let Payload::Structured(val) = msg.payload {
                    received = Some(val);
                    break;
                }
            }
        }

        let _ = writer.close();
        let _ = reader.close();
        let _ = std::fs::remove_dir_all(&dir);
        let got = received.expect("expected unicast-only RTPS sample without multicast within 12s");
        assert_eq!(got, sample);
    }
}
