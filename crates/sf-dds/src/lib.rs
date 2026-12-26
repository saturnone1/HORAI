//! RTI Connext DDS adapter driven only by an XML file (types, topics, QoS, entities).
//!
//! * Without the `connext` feature this crate still compiles and tests; opening a transport
//!   returns [`Error::Unsupported`]. No RTI header, library or license file is needed.
//! * With `--features connext` (and `NDDSHOME` pointing at a local RTI install) a thin C shim is
//!   compiled against the installed headers and linked to `nddsc`. Samples travel as JSON through
//!   DynamicData, so there is no per-type code generation.
//!
//! Entity naming follows RTI XML App Creation: a participant is `Library::Participant`,
//! writers/readers are `Publisher::Writer` / `Subscriber::Reader` inside that participant.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sf_core::{Capabilities, Discovery, QosModel, TimeDomain, TransportKind, TypeModel};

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

#[cfg(feature = "connext")]
mod connext;
#[cfg(feature = "connext")]
pub use connext::DdsTransport;

#[cfg(not(feature = "connext"))]
mod disabled {
    use super::*;
    use sf_core::{Error, Result};

    /// Placeholder when built without the SDK. Cannot be constructed.
    pub struct DdsTransport {
        _never: std::convert::Infallible,
    }

    impl DdsTransport {
        pub fn open(_cfg: DdsConfig) -> Result<Self> {
            Err(Error::Unsupported {
                kind: TransportKind::Dds,
                feature: "RTI Connext (build with --features connext and NDDSHOME set)",
            })
        }
    }
}
#[cfg(not(feature = "connext"))]
pub use disabled::DdsTransport;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_describe_dds_without_pretending_to_be_tcp() {
        let c = capabilities();
        assert_eq!(c.kind, TransportKind::Dds);
        assert_eq!(c.types, TypeModel::XmlDynamicTypes);
        assert_eq!(c.time, TimeDomain::SourceWallClock);
    }

    #[cfg(not(feature = "connext"))]
    #[test]
    fn without_sdk_open_reports_what_is_missing() {
        let err = DdsTransport::open(DdsConfig {
            xml_path: "app.xml".into(),
            participant: "L::P".into(),
            writers: vec![],
            readers: vec![],
        })
        .err()
        .expect("must fail without the connext feature");
        assert!(err.to_string().contains("connext"), "{err}");
    }

    #[test]
    fn config_parses_from_json() {
        let c: DdsConfig = serde_json::from_str(
            r#"{"xml_path":"a.xml","participant":"L::P","writers":["P::W"],"readers":["S::R"]}"#,
        )
        .unwrap();
        assert_eq!(c.writers, ["P::W"]);
    }
}
