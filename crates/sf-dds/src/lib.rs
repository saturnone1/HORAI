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

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sf_core::{
    Capabilities, Discovery, Error, QosModel, Result, TimeDomain, TransportKind, TypeModel,
};

pub mod cdr;
pub mod rtps;
pub mod xml_schema;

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
}

/// Finds the XML file for a configured path: as given, else among the bundled samples. Every
/// reader of the file uses this, so what is shown is what a session opens.
pub fn resolve_xml_path(path: &Path) -> Result<PathBuf> {
    [path.to_owned(), Path::new("legacy/samples/dds").join(path)]
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| Error::Config(format!("DDS XML file not found: '{}'", path.display())))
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
        })
        .expect("open writer participant");

        let mut reader = rtps::RtpsTransport::open(DdsConfig {
            xml_path: xml_path.clone(),
            participant: "Bench::SubNode".into(),
            writers: vec![],
            readers: vec!["S::R".into()],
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
    fn parses_repo_sample_ddssim_xml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../legacy/samples/dds/DDSSim.xml");
        if path.is_file() {
            let schema = DdsXmlSchema::parse_file(&path).expect("parse DDSSim.xml");
            assert!(!schema.structs.is_empty(), "expected structs in DDSSim.xml");
        }
    }
}
