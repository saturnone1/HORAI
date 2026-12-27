//! DDS XML as structured data: types with their fields, topics, endpoints and QoS.

use serde::Serialize;
use serde_json::{json, Map, Value};
use sf_core::{Error, Result};
use sf_dds::documents::Catalog;
use sf_dds::xml_schema::{
    DdsXmlSchema, DurabilityKind, EndpointBinding, HistoryKind, MemberDef, QosSpec,
    ReliabilityKind, StructDef,
};
use std::path::Path;

use crate::topics::{read_documents, DocumentRef};

/// Values generated for one sample. Nested types multiply, and files come from outside.
const MAX_SAMPLE_VALUES: usize = 5000;
const MAX_SAMPLE_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumValue {
    pub name: String,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumInfo {
    pub name: String,
    pub values: Vec<EnumValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Basic,
    Enum,
    Struct,
    /// Refers to a type the file does not define.
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldInfo {
    pub name: String,
    pub kind: FieldKind,
    /// `uint16`, or the full name of the enum or struct.
    #[serde(rename = "type")]
    pub type_name: String,
    pub sequence: bool,
    pub array_len: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypeInfo {
    pub name: String,
    pub fields: Vec<FieldInfo>,
    /// A valid message to start from.
    pub sample: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopicInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QosInfo {
    pub reliability: &'static str,
    pub durability: &'static str,
    /// `None` keeps all samples.
    pub history_depth: Option<i32>,
    pub partitions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QosProfileInfo {
    pub name: String,
    #[serde(flatten)]
    pub qos: QosInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointInfo {
    /// Usable as `writer` or `reader` in a DDS profile.
    pub name: String,
    pub topic: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub qos: QosInfo,
}

/// All lists are sorted by name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SchemaInfo {
    pub source: String,
    pub format: &'static str,
    pub domain_id: u16,
    pub types: Vec<TypeInfo>,
    pub enums: Vec<EnumInfo>,
    pub topics: Vec<TopicInfo>,
    pub writers: Vec<EndpointInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_writer: Option<EndpointInfo>,
    pub readers: Vec<EndpointInfo>,
    pub qos_profiles: Vec<QosProfileInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Clients may only name operator-provisioned files: no directories, URLs or traversal.
pub fn valid_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.ends_with(".xml") || lower.ends_with(".idl") || lower.ends_with(".msg"))
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Reads the file a DDS session with the same `xml` would use.
pub fn read_file(name: &str) -> Result<String> {
    if !valid_file_name(name) {
        return Err(Error::Config("invalid DDS schema filename".into()));
    }
    match sf_dds::resolve_xml_path(Path::new(name)) {
        Ok(path) => Ok(std::fs::read_to_string(path)?),
        // The samples also work where their files are not.
        Err(e) => crate::samples::document(name).map(str::to_owned).ok_or(e),
    }
}

/// Everything the documents define together, and what is wrong with them.
#[derive(Debug, Serialize)]
pub struct CatalogInfo {
    #[serde(flatten)]
    pub catalog: Catalog,
    pub types: Vec<TypeInfo>,
    pub enums: Vec<EnumInfo>,
}

pub fn read_catalog(documents: &[DocumentRef]) -> Result<CatalogInfo> {
    let catalog = Catalog::read(&read_documents(documents)?);
    let (types, enums) = types(&catalog.schema);
    Ok(CatalogInfo {
        catalog,
        types,
        enums,
    })
}

pub fn load(name: &str) -> Result<SchemaInfo> {
    parse(&read_file(name)?, name)
}

/// Describes DDS schema text (`.xml`, `.idl`, or `.msg`); `source` is used for format detection and display.
pub fn parse(text: &str, source: &str) -> Result<SchemaInfo> {
    parse_for_writer(text, source, None, None)
}

/// With a participant the domain and the writer are the ones a session with it gets, or an error
/// that says what the schema has instead.
pub fn parse_for_writer(
    text: &str,
    source: &str,
    participant: Option<&str>,
    writer: Option<&str>,
) -> Result<SchemaInfo> {
    let schema = DdsXmlSchema::parse_schema(source, text)?;
    let domain_id = match participant {
        Some(participant) => schema.domain_in(participant)?,
        None => schema.domain_id,
    };
    let resolved_writer = writer
        .filter(|w| !w.trim().is_empty())
        .map(|name| {
            let binding = match participant {
                Some(participant) => schema.writer_in(participant, name)?,
                None => schema.resolve_writer(name),
            };
            Ok::<_, Error>(EndpointInfo {
                name: name.into(),
                topic: binding.topic,
                type_name: binding.type_name,
                qos: qos(&binding.qos),
            })
        })
        .transpose()?;
    let (types, enums) = types(&schema);
    let mut topics: Vec<_> = schema
        .topics
        .iter()
        .map(|(name, type_name)| TopicInfo {
            name: name.clone(),
            type_name: type_name.clone(),
        })
        .collect();
    topics.sort_by(|a, b| a.name.cmp(&b.name));
    let mut qos_profiles: Vec<_> = schema
        .qos_profiles
        .iter()
        .map(|(name, spec)| QosProfileInfo {
            name: name.clone(),
            qos: qos(spec),
        })
        .collect();
    qos_profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(SchemaInfo {
        source: source.to_owned(),
        format: schema.format.as_str(),
        domain_id,
        types,
        enums,
        topics,
        writers: endpoints(schema.writers.iter()),
        resolved_writer,
        readers: endpoints(schema.readers.iter()),
        qos_profiles,
        warnings: schema.warnings,
    })
}

/// Structs and enums with their full names, sorted.
pub fn types(schema: &DdsXmlSchema) -> (Vec<TypeInfo>, Vec<EnumInfo>) {
    // The maps also hold short aliases of scoped names; the definition knows its full name.
    let mut types: Vec<_> = schema
        .structs
        .iter()
        .filter(|(key, def)| **key == def.name)
        .map(|(_, def)| TypeInfo {
            name: def.name.clone(),
            fields: def.members.iter().map(|m| field(schema, m)).collect(),
            sample: sample(schema, def, 0, &mut MAX_SAMPLE_VALUES.clone()),
        })
        .collect();
    types.sort_by(|a, b| a.name.cmp(&b.name));
    let mut enums: Vec<_> = schema
        .enums
        .iter()
        .filter(|(key, def)| **key == def.name)
        .map(|(_, def)| EnumInfo {
            name: def.name.clone(),
            values: def
                .values
                .iter()
                .map(|(name, value)| EnumValue {
                    name: name.clone(),
                    value: *value,
                })
                .collect(),
        })
        .collect();
    enums.sort_by(|a, b| a.name.cmp(&b.name));
    (types, enums)
}

fn endpoints<'a>(
    bindings: impl Iterator<Item = (&'a String, &'a EndpointBinding)>,
) -> Vec<EndpointInfo> {
    let mut out: Vec<_> = bindings
        .filter(|(key, binding)| **key == binding.name)
        .map(|(_, binding)| EndpointInfo {
            name: binding.name.clone(),
            topic: binding.topic.clone(),
            type_name: binding.type_name.clone(),
            qos: qos(&binding.qos),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn qos(spec: &QosSpec) -> QosInfo {
    QosInfo {
        reliability: match spec.reliability {
            ReliabilityKind::BestEffort => "best_effort",
            ReliabilityKind::Reliable => "reliable",
        },
        durability: match spec.durability {
            DurabilityKind::Volatile => "volatile",
            DurabilityKind::TransientLocal => "transient_local",
            DurabilityKind::Transient => "transient",
            DurabilityKind::Persistent => "persistent",
        },
        history_depth: match spec.history {
            HistoryKind::KeepLast(depth) => Some(depth),
            HistoryKind::KeepAll => None,
        },
        partitions: spec.partitions.clone(),
    }
}

fn field(schema: &DdsXmlSchema, member: &MemberDef) -> FieldInfo {
    let (kind, type_name) = match (member.kind.as_str(), &member.non_basic) {
        ("nonBasic", target) => {
            let target = target.as_deref().unwrap_or_default();
            if let Some(def) = schema.resolve_enum(target) {
                (FieldKind::Enum, def.name.clone())
            } else if let Some(def) = schema.resolve_struct(target) {
                (FieldKind::Struct, def.name.clone())
            } else {
                (FieldKind::Unresolved, target.to_owned())
            }
        }
        (basic, _) => (FieldKind::Basic, basic.to_owned()),
    };
    FieldInfo {
        name: member.name.clone(),
        kind,
        type_name,
        sequence: member.is_sequence,
        array_len: member.array_len,
    }
}

fn sample(schema: &DdsXmlSchema, def: &StructDef, depth: usize, left: &mut usize) -> Value {
    let mut object = Map::new();
    if depth >= MAX_SAMPLE_DEPTH {
        return Value::Object(object);
    }
    for member in &def.members {
        if *left == 0 {
            break;
        }
        *left -= 1;
        let value = if member.is_sequence {
            json!([])
        } else if let Some(len) = member.array_len {
            // Missing elements are encoded as zero, so a long array may stay short here.
            let mut items = Vec::new();
            while items.len() < len && *left > 0 {
                *left -= 1;
                items.push(scalar(schema, member, depth, left));
            }
            Value::Array(items)
        } else {
            scalar(schema, member, depth, left)
        };
        object.insert(member.name.clone(), value);
    }
    Value::Object(object)
}

fn scalar(schema: &DdsXmlSchema, member: &MemberDef, depth: usize, left: &mut usize) -> Value {
    match member.kind.as_str() {
        "boolean" => json!(false),
        "string" | "wstring" => json!(""),
        "float32" | "float" | "float64" | "double" => json!(0.0),
        "nonBasic" => {
            let target = member.non_basic.as_deref().unwrap_or_default();
            if let Some(def) = schema.resolve_enum(target) {
                def.values.first().map_or(json!(0), |(name, _)| json!(name))
            } else if let Some(def) = schema.resolve_struct(target) {
                sample(schema, def, depth + 1, left)
            } else {
                Value::Null
            }
        }
        _ => json!(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_xml_idl_and_msg_filenames_only() {
        assert!(valid_file_name("robot_topics.xml"));
        assert!(valid_file_name("horai_sample.idl"));
        assert!(valid_file_name("RobotCmd.msg"));
        assert!(!valid_file_name("../secret.idl"));
        assert!(!valid_file_name("dir/file.idl"));
        assert!(!valid_file_name("notes.txt"));
    }

    #[test]
    fn parses_idl_and_msg_into_schema_info_with_samples_and_warnings() {
        let idl = r#"
        module demo {
            enum Kind { A = 0, B = 1 };
            struct Telemetry {
                @key unsigned long id;
                Kind kind;
                string<32> label;
                float vec[2];
            };
        };
        "#;
        let info = parse_for_writer(idl, "demo.idl", None, Some("demo::Telemetry")).unwrap();
        assert_eq!(info.format, "idl");
        assert_eq!(info.domain_id, 0);
        assert_eq!(info.types.len(), 1);
        assert_eq!(info.types[0].name, "demo::Telemetry");
        assert_eq!(info.types[0].sample["kind"], "A");
        assert_eq!(info.types[0].sample["vec"], json!([0.0, 0.0]));
        assert!(info.warnings.iter().any(|w| w.contains("@key")));
        let bound = info.resolved_writer.expect("resolved writer");
        assert_eq!(bound.topic, "Telemetry");
        assert_eq!(bound.type_name, "demo::Telemetry");

        let msg = "uint32 seq\nstring text\nfloat64[2] coords\n";
        let minfo = parse(msg, "Ping.msg").unwrap();
        assert_eq!(minfo.format, "msg");
        assert_eq!(minfo.types[0].name, "Ping");
        assert_eq!(minfo.types[0].sample["coords"], json!([0.0, 0.0]));
    }
}
