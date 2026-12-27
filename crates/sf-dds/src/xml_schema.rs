//! Pure-Rust parser for RTI Connext / OMG DDS XML files (types, topics, QoS, participants).

use std::collections::HashMap;
use std::path::Path;

use sf_core::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDef {
    pub name: String,
    pub values: Vec<(String, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberDef {
    pub name: String,
    pub kind: String,
    pub non_basic: Option<String>,
    pub array_len: Option<usize>,
    pub is_sequence: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDef {
    pub name: String,
    pub members: Vec<MemberDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReliabilityKind {
    BestEffort,
    Reliable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurabilityKind {
    Volatile,
    TransientLocal,
    Transient,
    Persistent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryKind {
    KeepLast(i32),
    KeepAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QosSpec {
    pub reliability: ReliabilityKind,
    pub durability: DurabilityKind,
    pub history: HistoryKind,
    pub partitions: Vec<String>,
}

impl Default for QosSpec {
    fn default() -> Self {
        Self {
            reliability: ReliabilityKind::Reliable,
            durability: DurabilityKind::Volatile,
            history: HistoryKind::KeepLast(16),
            partitions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointBinding {
    pub name: String,
    pub topic: String,
    pub type_name: String,
    pub qos: QosSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SchemaFormat {
    #[default]
    Xml,
    Idl,
    Msg,
}

impl SchemaFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Xml => "xml",
            Self::Idl => "idl",
            Self::Msg => "msg",
        }
    }
}

/// Unified DDS schema IR (XML, OMG IDL, and ROS 2 / DDS `.msg`).
pub type DdsSchema = DdsXmlSchema;

#[derive(Debug, Clone, Default)]
pub struct DdsXmlSchema {
    pub format: SchemaFormat,
    pub domain_id: u16,
    pub enums: HashMap<String, EnumDef>,
    pub structs: HashMap<String, StructDef>,
    pub qos_profiles: HashMap<String, QosSpec>,
    pub topics: HashMap<String, String>, // topic_name -> type_name
    pub writers: HashMap<String, EndpointBinding>,
    pub readers: HashMap<String, EndpointBinding>,
    /// Honest diagnostics for unsupported or approximated constructs/annotations (e.g. `@key`, `@mutable`).
    pub warnings: Vec<String>,
}

impl DdsXmlSchema {
    pub fn parse_file(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            Error::Config(format!("cannot read DDS schema '{}': {e}", path.display()))
        })?;
        Self::parse_schema(&path.to_string_lossy(), &text)
    }

    /// Auto-detects schema format from file extension (`.xml`, `.idl`, `.msg`) and content,
    /// returning a unified [`DdsXmlSchema`].
    pub fn parse_schema(source_name: &str, content: &str) -> Result<Self> {
        match detect_format(source_name, content) {
            SchemaFormat::Xml => Self::parse_str(content),
            SchemaFormat::Idl => crate::idl_schema::parse_idl_str(source_name, content),
            SchemaFormat::Msg => crate::msg_schema::parse_msg_str(source_name, content),
        }
    }

    /// Rejects a type that contains itself (directly or through other structs), which has no
    /// finite encoding. Sequences may refer back; their length ends the recursion. Unused
    /// types are not checked, so a schema can still be read and shown with a bad one in it.
    pub fn validate_type(&self, type_name: &str) -> Result<()> {
        fn visit<'a>(
            schema: &'a DdsXmlSchema,
            st: &'a StructDef,
            path: &mut Vec<&'a str>,
            done: &mut std::collections::HashSet<&'a str>,
        ) -> Result<()> {
            if done.contains(st.name.as_str()) {
                return Ok(());
            }
            if path.contains(&st.name.as_str()) {
                return Err(Error::Config(format!(
                    "type '{}' contains itself (recursive types are not supported)",
                    st.name
                )));
            }
            path.push(&st.name);
            for member in st.members.iter().filter(|m| !m.is_sequence) {
                if member.kind != "nonBasic" {
                    continue;
                }
                let target = member.non_basic.as_deref().unwrap_or("");
                if let Some(inner) = schema.resolve_struct(target) {
                    visit(schema, inner, path, done)?;
                }
            }
            path.pop();
            done.insert(&st.name);
            Ok(())
        }
        match self.resolve_struct(type_name) {
            Some(st) => visit(
                self,
                st,
                &mut Vec::new(),
                &mut std::collections::HashSet::new(),
            ),
            None => Ok(()),
        }
    }

    pub fn parse_str(xml: &str) -> Result<Self> {
        let doc = roxmltree::Document::parse(xml)
            .map_err(|e| Error::Config(format!("invalid DDS XML: {e}")))?;
        let mut schema = Self::default();

        // 1. Parse <types> (enums & structs, preserving module::Name and short Name)
        for node in doc.descendants().filter(|n| n.is_element()) {
            match node.tag_name().name() {
                "enum" => {
                    if let Some(name) = attr_trimmed(node, "name") {
                        let values = node
                            .children()
                            .filter(|c| c.is_element() && c.tag_name().name() == "enumerator")
                            .filter_map(|c| {
                                let ename = attr_trimmed(c, "name")?;
                                let val = attr_trimmed(c, "value")
                                    .and_then(|v| v.parse::<i32>().ok())
                                    .unwrap_or(0);
                                Some((ename, val))
                            })
                            .collect();
                        let fq = scoped_name(node, &name);
                        let def = EnumDef {
                            name: fq.clone(),
                            values,
                        };
                        schema.enums.insert(fq, def.clone());
                        schema.enums.entry(name).or_insert(def);
                    }
                }
                "struct" => {
                    if let Some(name) = attr_trimmed(node, "name") {
                        let members: Vec<MemberDef> = node
                            .children()
                            .filter(|c| c.is_element() && c.tag_name().name() == "member")
                            .filter_map(|c| {
                                let mname = attr_trimmed(c, "name")?;
                                let kind =
                                    attr_trimmed(c, "type").unwrap_or_else(|| "string".into());
                                let non_basic = attr_trimmed(c, "nonBasicTypeName");
                                let array_len = attr_trimmed(c, "arrayDimensions").and_then(|s| {
                                    s.split(',').next()?.trim().parse::<usize>().ok()
                                });
                                let is_sequence = c.attribute("sequenceMaxLength").is_some();
                                Some(MemberDef {
                                    name: mname,
                                    kind,
                                    non_basic,
                                    array_len,
                                    is_sequence,
                                })
                            })
                            .collect();
                        let fq = scoped_name(node, &name);
                        let def = StructDef {
                            name: fq.clone(),
                            members,
                        };
                        schema.structs.insert(fq, def.clone());
                        schema.structs.entry(name).or_insert(def);
                    }
                }
                "qos_profile" => {
                    if let Some(name) = attr_trimmed(node, "name") {
                        let qos = parse_qos_node(node);
                        schema.qos_profiles.insert(name, qos);
                    }
                }
                "domain" => {
                    if let Some(id) = attr_trimmed(node, "domain_id").and_then(|v| v.parse().ok()) {
                        schema.domain_id = id;
                    }
                    for topic in node
                        .children()
                        .filter(|c| c.is_element() && c.tag_name().name() == "topic")
                    {
                        if let (Some(tname), Some(tref)) = (
                            attr_trimmed(topic, "name"),
                            attr_trimmed(topic, "register_type_ref"),
                        ) {
                            schema.topics.insert(tname, tref);
                        }
                    }
                }
                "topic" => {
                    if let (Some(tname), Some(tref)) = (
                        attr_trimmed(node, "name"),
                        attr_trimmed(node, "register_type_ref")
                            .or_else(|| attr_trimmed(node, "type_name")),
                    ) {
                        schema.topics.entry(tname).or_insert(tref);
                    }
                }
                _ => {}
            }
        }

        // 2. Parse XML-App-Creation <domain_participant> -> <publisher>/<data_writer> & <subscriber>/<data_reader>
        for part in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "domain_participant")
        {
            if let Some(id) = attr_trimmed(part, "domain_id").and_then(|v| v.parse().ok()) {
                schema.domain_id = id;
            }
            for pub_node in part
                .children()
                .filter(|c| c.is_element() && c.tag_name().name() == "publisher")
            {
                let pub_name = attr_trimmed(pub_node, "name").unwrap_or_default();
                let pub_qos = parse_qos_node(pub_node);
                for dw in pub_node
                    .children()
                    .filter(|c| c.is_element() && c.tag_name().name() == "data_writer")
                {
                    if let Some(wname) = attr_trimmed(dw, "name") {
                        let full = if pub_name.is_empty() {
                            wname.clone()
                        } else {
                            format!("{pub_name}::{wname}")
                        };
                        let topic = attr_trimmed(dw, "topic_ref").unwrap_or_else(|| wname.clone());
                        let type_name = schema
                            .topics
                            .get(&topic)
                            .cloned()
                            .unwrap_or_else(|| topic.clone());
                        let qos = merge_qos(&pub_qos, dw, &schema.qos_profiles);
                        let binding = EndpointBinding {
                            name: full.clone(),
                            topic,
                            type_name,
                            qos,
                        };
                        schema.writers.insert(full, binding.clone());
                        schema.writers.entry(wname).or_insert(binding);
                    }
                }
            }
            for sub_node in part
                .children()
                .filter(|c| c.is_element() && c.tag_name().name() == "subscriber")
            {
                let sub_name = attr_trimmed(sub_node, "name").unwrap_or_default();
                let sub_qos = parse_qos_node(sub_node);
                for dr in sub_node
                    .children()
                    .filter(|c| c.is_element() && c.tag_name().name() == "data_reader")
                {
                    if let Some(rname) = attr_trimmed(dr, "name") {
                        let full = if sub_name.is_empty() {
                            rname.clone()
                        } else {
                            format!("{sub_name}::{rname}")
                        };
                        let topic = attr_trimmed(dr, "topic_ref").unwrap_or_else(|| rname.clone());
                        let type_name = schema
                            .topics
                            .get(&topic)
                            .cloned()
                            .unwrap_or_else(|| topic.clone());
                        let qos = merge_qos(&sub_qos, dr, &schema.qos_profiles);
                        let binding = EndpointBinding {
                            name: full.clone(),
                            topic,
                            type_name,
                            qos,
                        };
                        schema.readers.insert(full, binding.clone());
                        schema.readers.entry(rname).or_insert(binding);
                    }
                }
            }
        }

        Ok(schema)
    }

    pub fn resolve_struct(&self, name: &str) -> Option<&StructDef> {
        let short = name.rsplit("::").next().unwrap_or(name);
        self.structs.get(name).or_else(|| self.structs.get(short))
    }

    pub fn resolve_enum(&self, name: &str) -> Option<&EnumDef> {
        let short = name.rsplit("::").next().unwrap_or(name);
        self.enums.get(name).or_else(|| self.enums.get(short))
    }

    pub fn resolve_writer(&self, name: &str) -> EndpointBinding {
        if let Some(b) = self.writers.get(name) {
            return b.clone();
        }
        let short = name.rsplit("::").next().unwrap_or(name);
        if let Some(b) = self.writers.get(short) {
            return b.clone();
        }
        let topic = short.to_owned();
        let type_name = self
            .topics
            .get(&topic)
            .cloned()
            .or_else(|| self.resolve_struct(name).map(|s| s.name.clone()))
            .or_else(|| self.resolve_struct(&topic).map(|s| s.name.clone()))
            .unwrap_or_else(|| topic.clone());
        // The schema preview and transport parse independently. Use the same fallback
        // across processes even when multiple profiles exist and no writer was declared.
        let qos = self
            .qos_profiles
            .iter()
            .min_by_key(|(name, _)| *name)
            .map(|(_, qos)| qos.clone())
            .unwrap_or_default();
        EndpointBinding {
            name: name.to_owned(),
            topic,
            type_name,
            qos,
        }
    }

    pub fn resolve_reader(&self, name: &str) -> EndpointBinding {
        if let Some(b) = self.readers.get(name) {
            return b.clone();
        }
        let short = name.rsplit("::").next().unwrap_or(name);
        if let Some(b) = self.readers.get(short) {
            return b.clone();
        }
        self.resolve_writer(name)
    }
}

fn detect_format(source_name: &str, content: &str) -> SchemaFormat {
    let lower = source_name.trim().to_ascii_lowercase();
    if lower.ends_with(".idl") {
        return SchemaFormat::Idl;
    }
    if lower.ends_with(".msg") {
        return SchemaFormat::Msg;
    }
    if lower.ends_with(".xml") {
        return SchemaFormat::Xml;
    }
    let trimmed = content.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('<') {
        return SchemaFormat::Xml;
    }
    // Check for IDL keywords + braces/semicolons
    let looks_idl = trimmed.contains('{')
        && trimmed.contains(';')
        && (trimmed.contains("struct ")
            || trimmed.contains("module ")
            || trimmed.contains("enum ")
            || trimmed.contains("typedef "));
    if looks_idl {
        SchemaFormat::Idl
    } else {
        SchemaFormat::Msg
    }
}

fn attr_trimmed(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.attribute(name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn scoped_name(node: roxmltree::Node<'_, '_>, leaf: &str) -> String {
    let mut parts = vec![leaf.to_owned()];
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.is_element() && p.tag_name().name() == "module" {
            if let Some(m) = attr_trimmed(p, "name") {
                parts.push(m);
            }
        }
        cur = p.parent();
    }
    parts.reverse();
    parts.join("::")
}

fn parse_qos_node(node: roxmltree::Node<'_, '_>) -> QosSpec {
    let mut qos = QosSpec::default();
    for d in node.descendants().filter(|n| n.is_element()) {
        match d.tag_name().name() {
            "reliability" => {
                if let Some(k) = child_text(d, "kind") {
                    qos.reliability = if k.contains("BEST_EFFORT") {
                        ReliabilityKind::BestEffort
                    } else {
                        ReliabilityKind::Reliable
                    };
                }
            }
            "durability" => {
                if let Some(k) = child_text(d, "kind") {
                    qos.durability = if k.contains("TRANSIENT_LOCAL") {
                        DurabilityKind::TransientLocal
                    } else if k.contains("PERSISTENT") {
                        DurabilityKind::Persistent
                    } else if k.contains("TRANSIENT") {
                        DurabilityKind::Transient
                    } else {
                        DurabilityKind::Volatile
                    };
                }
            }
            "history" => {
                if let Some(k) = child_text(d, "kind") {
                    if k.contains("KEEP_ALL") {
                        qos.history = HistoryKind::KeepAll;
                    } else {
                        let depth = child_text(d, "depth")
                            .and_then(|v| v.parse::<i32>().ok())
                            .unwrap_or(16)
                            .max(1);
                        qos.history = HistoryKind::KeepLast(depth);
                    }
                }
            }
            "partition" => {
                let elems: Vec<String> = d
                    .descendants()
                    .filter(|c| c.is_element() && c.tag_name().name() == "element")
                    .filter_map(|c| c.text().map(|t| t.trim().to_owned()))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !elems.is_empty() {
                    qos.partitions = elems;
                }
            }
            _ => {}
        }
    }
    qos
}

fn merge_qos(
    parent: &QosSpec,
    entity: roxmltree::Node<'_, '_>,
    profiles: &HashMap<String, QosSpec>,
) -> QosSpec {
    let mut out = parent.clone();
    let base_ref = attr_trimmed(entity, "base_name").or_else(|| {
        entity
            .children()
            .filter(|c| c.is_element())
            .find_map(|c| attr_trimmed(c, "base_name"))
    });
    if let Some(base_ref) = base_ref {
        let short = base_ref.rsplit("::").next().unwrap_or(&base_ref);
        if let Some(p) = profiles.get(&base_ref).or_else(|| profiles.get(short)) {
            out = p.clone();
        }
    }
    let has_inline = entity.descendants().any(|n| {
        n.is_element()
            && matches!(
                n.tag_name().name(),
                "reliability" | "durability" | "history" | "partition"
            )
    });
    if has_inline {
        let inline = parse_qos_node(entity);
        out.reliability = inline.reliability;
        out.durability = inline.durability;
        out.history = inline.history;
        if !inline.partitions.is_empty() {
            out.partitions = inline.partitions;
        }
    }
    out
}

fn child_text(node: roxmltree::Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == tag)
        .and_then(|c| c.text())
        .map(|s| s.trim().to_owned())
}
