//! Turns what a DDS profile asks for into the one schema file that `sf-dds` opens.

use sf_core::{Error, Result};
use sf_dds::xml_schema::{DdsXmlSchema, EndpointBinding, SchemaFormat};
use std::{
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Names as in the profile; an empty writer or reader is not used.
#[derive(Clone, Copy)]
pub struct Endpoints<'a> {
    pub participant: &'a str,
    pub writer: &'a str,
    pub reader: &'a str,
}

/// The file to open. A generated one is deleted with this value.
pub enum Source {
    Existing(PathBuf),
    Generated {
        path: PathBuf,
        /// Holds the entities instead of the participant in the profile.
        participant: Option<&'static str>,
    },
}

/// The participant that `declare_with_qos` adds.
const OVERRIDE: &str = "HoraiOverride::P";

impl Source {
    pub fn prepare(
        file: Option<&str>,
        content: Option<String>,
        qos: Option<&str>,
        endpoints: Endpoints<'_>,
    ) -> Result<Self> {
        let file = file.unwrap_or_default();
        let mut text = match (content, qos) {
            (None, None) => return Ok(Self::Existing(file.into())),
            (Some(content), _) => content,
            (None, Some(_)) => fs::read_to_string(sf_dds::resolve_xml_path(Path::new(file))?)?,
        };
        // Refused here with a message, rather than by the backend from a file nobody knows.
        let format = DdsXmlSchema::parse_schema(file, &text)?.format;
        if format == SchemaFormat::Msg && file.is_empty() {
            // Its type is named after the file. Anything unknown is taken for this format too.
            return Err(Error::Config(
                "xml_content must be DDS XML or IDL; a .msg needs a file on the server".into(),
            ));
        }
        let mut participant = None;
        if let Some(qos) = qos {
            if format != SchemaFormat::Xml {
                return Err(Error::Config(
                    "a QoS override needs DDS XML, the only format with QoS profiles".into(),
                ));
            }
            text = if crate::dds_backend() == "connext" {
                replace_qos(&text, endpoints, qos)?
            } else {
                participant = Some(OVERRIDE);
                declare_with_qos(&text, endpoints, qos)?
            };
        }
        Self::generate(&text, format, participant)
    }

    fn generate(
        text: &str,
        format: SchemaFormat,
        participant: Option<&'static str>,
    ) -> Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("horai-dds-{}-{n}.{}", std::process::id(), format.as_str());
        let path = std::env::temp_dir().join(name);
        // Left behind by a process that crashed and had the same id.
        let _ = fs::remove_file(&path);
        let mut file = fs::File::create_new(&path)?;
        let source = Self::Generated { path, participant };
        file.write_all(text.as_bytes())?;
        Ok(source)
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::Existing(path) | Self::Generated { path, .. } => path,
        }
    }

    /// The participant to open in the file, for the one in the profile.
    pub fn participant(&self, asked: String) -> String {
        match self {
            Self::Generated {
                participant: Some(name),
                ..
            } => (*name).to_owned(),
            _ => asked,
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Self::Generated { path, .. } = self {
            let _ = fs::remove_file(path);
        }
    }
}

type Node<'a> = roxmltree::Node<'a, 'a>;

fn parse(xml: &str) -> Result<roxmltree::Document<'_>> {
    roxmltree::Document::parse(xml).map_err(|e| Error::Config(format!("invalid DDS XML: {e}")))
}

fn named<'a>(node: Node<'a>, tag: &str) -> Option<&'a str> {
    (node.tag_name().name() == tag)
        .then(|| node.attribute("name"))
        .flatten()
        .map(str::trim)
}

/// `Library::Profile` for a full or short name.
fn find_profile(doc: &roxmltree::Document<'_>, wanted: &str) -> Result<String> {
    let mut all: Vec<(String, &str)> = doc
        .descendants()
        .filter_map(|node| {
            let name = named(node, "qos_profile")?;
            let library = node.parent().and_then(|p| named(p, "qos_library"));
            let full = library.map_or(name.to_owned(), |library| format!("{library}::{name}"));
            Some((full, name))
        })
        .collect();
    all.sort();
    let matching = |by: &dyn Fn(&(String, &str)) -> bool| {
        let found: Vec<_> = all.iter().filter(|p| by(p)).collect();
        match found[..] {
            [(full, _)] => Some(full.clone()),
            _ => None,
        }
    };
    let found = matching(&|(full, _)| full == wanted).or_else(|| matching(&|(_, n)| *n == wanted));
    found.ok_or_else(|| {
        let known: Vec<_> = all.iter().map(|(full, _)| full.as_str()).collect();
        let known = known.join(", ");
        Error::Config(format!(
            "no single QoS profile '{wanted}' in the XML; it has: {known}"
        ))
    })
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// For the built-in backend, which also accepts writers and readers that are not declared:
/// declares them again in a participant of their own, in the domain of the one in the profile.
fn declare_with_qos(xml: &str, endpoints: Endpoints<'_>, qos: &str) -> Result<String> {
    let doc = parse(xml)?;
    let profile = find_profile(&doc, qos)?;
    let short = profile.rsplit("::").next().unwrap_or(&profile);
    let same = doc
        .descendants()
        .filter(|node| named(*node, "qos_profile") == Some(short));
    if same.count() > 1 {
        // It keeps profiles by their short name only.
        return Err(Error::Config(format!(
            "several libraries have a QoS profile '{short}', which this DDS backend cannot tell apart"
        )));
    }
    let schema = DdsXmlSchema::parse_str(xml)?;
    let mut topics = String::new();
    let mut entities = String::new();
    let mut declare = |name: &str,
                       binding: Option<EndpointBinding>,
                       outer: &str,
                       tag: &str,
                       qos: &str| {
        let Some(binding) = binding else {
            return;
        };
        let (group, leaf) = name.rsplit_once("::").unwrap_or(("", name));
        let topic = escape(&binding.topic);
        topics += &format!(
            r#"<topic name="{topic}" register_type_ref="{}"/>"#,
            escape(&binding.type_name)
        );
        entities += &format!(
            r#"<{outer} name="{}"><{tag} name="{}" topic_ref="{topic}"><{qos} base_name="{}"/></{tag}></{outer}>"#,
            escape(group),
            escape(leaf),
            escape(&profile)
        );
    };
    let Endpoints {
        participant,
        writer,
        reader,
    } = endpoints;
    let domain_id = schema.domain_in(participant)?;
    // An empty name is not used, and need not exist.
    let binding = |name: &str, found: &dyn Fn() -> Result<EndpointBinding>| {
        (!name.is_empty()).then(found).transpose()
    };
    let writing = binding(writer, &|| schema.writer_in(participant, writer))?;
    declare(
        writer,
        writing,
        "publisher",
        "data_writer",
        "datawriter_qos",
    );
    let reading = binding(reader, &|| schema.reader_in(participant, reader))?;
    declare(
        reader,
        reading,
        "subscriber",
        "data_reader",
        "datareader_qos",
    );

    let root = doc.root_element().range();
    let end = xml[root.clone()].rfind("</").map(|at| root.start + at);
    let end = end.ok_or_else(|| Error::Config("the DDS XML is empty".into()))?;
    let (before, after) = xml.split_at(end);
    Ok(format!(
        r#"{before}<domain_library name="HoraiOverride"><domain name="D" domain_id="{domain_id}">{topics}</domain></domain_library><domain_participant_library name="HoraiOverride"><domain_participant name="P" domain_ref="HoraiOverride::D">{entities}</domain_participant></domain_participant_library>{after}"#
    ))
}

/// For RTI Connext, which creates exactly the entities of the named participant: replaces the
/// QoS of the declared writer and reader.
fn replace_qos(xml: &str, endpoints: Endpoints<'_>, qos: &str) -> Result<String> {
    let doc = parse(xml)?;
    let profile = escape(&find_profile(&doc, qos)?);
    let participant = doc.descendants().find(|node| {
        let library = node
            .parent()
            .and_then(|p| named(p, "domain_participant_library"));
        named(*node, "domain_participant")
            .zip(library)
            .is_some_and(|(name, library)| format!("{library}::{name}") == endpoints.participant)
    });
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for (name, outer, tag, qos) in [
        (
            endpoints.writer,
            "publisher",
            "data_writer",
            "datawriter_qos",
        ),
        (
            endpoints.reader,
            "subscriber",
            "data_reader",
            "datareader_qos",
        ),
    ] {
        if name.is_empty() {
            continue;
        }
        let entity = participant.and_then(|participant| {
            let (group, leaf) = name.rsplit_once("::")?;
            let mut groups = participant.children();
            let group = groups.find(|node| named(*node, outer) == Some(group))?;
            group
                .children()
                .find(|node| named(*node, tag) == Some(leaf))
        });
        let entity = entity.ok_or_else(|| {
            Error::Config(format!(
                "a QoS override needs '{name}' to be declared in '{}'",
                endpoints.participant
            ))
        })?;
        let new = format!(r#"<{qos} base_name="{profile}"/>"#);
        let old = entity.children().find(|c| c.tag_name().name() == qos);
        edits.push(match (old, entity.first_child()) {
            (Some(old), _) => (old.range(), new),
            (None, Some(first)) => (first.range().start..first.range().start, new),
            (None, None) => {
                // `<data_writer .../>` or `<data_writer ...></data_writer>`
                let Range { start, end } = entity.range();
                let text = &xml[start..end];
                let tag_end = text.strip_suffix("/>").map(str::len);
                let tag_end = tag_end.or_else(|| Some(text.rfind("</")? - 1));
                let tag_end = start + tag_end.unwrap_or(text.len());
                (tag_end..end, format!(">{new}</{tag}>"))
            }
        });
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = xml.to_owned();
    for (range, text) in edits.into_iter().rev() {
        out.replace_range(range, &text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_dds::xml_schema::{DurabilityKind, ReliabilityKind};

    const XML: &str = r#"<?xml version="1.0"?>
<dds>
  <types><module name="M"><struct name="T"><member name="id" type="int32"/></struct></module></types>
  <qos_library name="Q">
    <qos_profile name="Fast"><datawriter_qos><reliability><kind>BEST_EFFORT_RELIABILITY_QOS</kind></reliability></datawriter_qos></qos_profile>
    <qos_profile name="Safe"><datawriter_qos><reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability><durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability></datawriter_qos></qos_profile>
  </qos_library>
  <domain_library name="D"><domain name="D" domain_id="7">
    <register_type name="T" type_ref="M::T"/><topic name="Top" register_type_ref="M::T"/>
  </domain></domain_library>
  <domain_participant_library name="L">
    <domain_participant name="A" domain_ref="D::D">
      <publisher name="P"><data_writer name="W" topic_ref="Top"><datawriter_qos base_name="Q::Safe"/></data_writer><data_writer name="X" topic_ref="Top"/></publisher>
      <subscriber name="S"><data_reader name="R" topic_ref="Top"></data_reader></subscriber>
    </domain_participant>
  </domain_participant_library>
</dds>"#;

    fn endpoints<'a>(writer: &'a str, reader: &'a str) -> Endpoints<'a> {
        Endpoints {
            participant: "L::A",
            writer,
            reader,
        }
    }

    #[test]
    fn both_backends_get_the_chosen_profile() {
        for apply in [declare_with_qos, replace_qos] {
            for writer in ["P::W", "P::X"] {
                let xml = apply(XML, endpoints(writer, "S::R"), "Q::Fast").unwrap();
                let schema = DdsXmlSchema::parse_str(&xml).unwrap();
                assert_eq!(schema.domain_id, 7);
                let bindings = [schema.resolve_writer(writer), schema.resolve_reader("S::R")];
                for binding in bindings {
                    assert_eq!(binding.qos.reliability, ReliabilityKind::BestEffort);
                    assert_eq!((&*binding.topic, &*binding.type_name), ("Top", "M::T"));
                }
            }
            // The other writer keeps its own, and an unused reader is left out.
            let xml = apply(XML, endpoints("P::X", ""), "Fast").unwrap();
            let schema = DdsXmlSchema::parse_str(&xml).unwrap();
            let other = schema.resolve_writer("P::W").qos;
            assert_eq!(other.durability, DurabilityKind::TransientLocal);
            let error = apply(XML, endpoints("P::W", ""), "Nope").unwrap_err();
            assert!(error.to_string().contains("Q::Fast, Q::Safe"), "{error}");
        }
    }

    #[test]
    fn the_override_is_for_the_chosen_participant() {
        let twins = XML.replace(
            "</domain_participant_library>",
            r#"<domain_participant name="B" domain_id="9"><publisher name="P"><data_writer name="W" topic_ref="Else"/></publisher></domain_participant></domain_participant_library>"#,
        );
        for (participant, domain, topic) in [("L::A", 7, "Top"), ("L::B", 9, "Else")] {
            let asked = Endpoints {
                participant,
                ..endpoints("P::W", "")
            };
            let xml = declare_with_qos(&twins, asked, "Q::Fast").unwrap();
            let schema = DdsXmlSchema::parse_str(&xml).unwrap();
            assert_eq!(schema.domain_in(OVERRIDE).unwrap(), domain);
            let writer = schema.writer_in(OVERRIDE, "P::W").unwrap();
            assert_eq!(writer.topic, topic);
            assert_eq!(writer.qos.reliability, ReliabilityKind::BestEffort);
        }
        let error = declare_with_qos(&twins, endpoints("P::Y", ""), "Q::Fast").unwrap_err();
        assert!(error.to_string().contains("it has: P::W, P::X"), "{error}");
    }

    #[test]
    fn entities_that_are_not_declared() {
        let both = endpoints("T", "T");
        let xml = declare_with_qos(XML, both, "Q::Fast").unwrap();
        let schema = DdsXmlSchema::parse_str(&xml).unwrap();
        for binding in [schema.resolve_writer("T"), schema.resolve_reader("T")] {
            assert_eq!(binding.qos.reliability, ReliabilityKind::BestEffort);
            assert_eq!((&*binding.topic, &*binding.type_name), ("T", "M::T"));
        }
        assert!(replace_qos(XML, both, "Q::Fast").is_err());
        let twice = XML.replace(
            "</dds>",
            r#"<qos_library name="Z"><qos_profile name="Fast"/></qos_library></dds>"#,
        );
        assert!(declare_with_qos(&twice, both, "Q::Fast").is_err());
    }

    #[test]
    fn generated_files_are_removed() {
        let source = Source::prepare(None, Some(XML.into()), None, endpoints("P::W", "")).unwrap();
        let path = source.path().to_owned();
        assert_eq!(fs::read_to_string(&path).unwrap(), XML);
        drop(source);
        assert!(!path.exists());
        assert!(Source::prepare(None, Some("<dds".into()), None, endpoints("", "")).is_err());
    }

    #[test]
    fn other_formats() {
        let prepare =
            |text: &str, qos| Source::prepare(None, Some(text.into()), qos, endpoints("T", ""));
        let idl = "module M { struct T { long id; }; };";
        let source = prepare(idl, None).unwrap();
        let schema = DdsXmlSchema::parse_file(source.path()).unwrap();
        assert_eq!(schema.format, SchemaFormat::Idl);
        assert_eq!(schema.resolve_writer("T").type_name, "M::T");
        assert!(prepare(idl, Some("Q::Fast")).is_err());
        assert!(prepare("int32 id\n", None).is_err());
    }
}
