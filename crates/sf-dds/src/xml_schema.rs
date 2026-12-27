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

/// A `<domain_participant>`, with what it inherits through `base_name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParticipantDef {
    /// `Library::Participant`
    pub name: String,
    /// The domain to join, or why it is not known.
    pub domain: std::result::Result<u16, String>,
    pub writers: Vec<EndpointBinding>,
    pub readers: Vec<EndpointBinding>,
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
    /// Every participant with only its own entities; see [`Self::writer_in`].
    pub participants: Vec<ParticipantDef>,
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

        let consts = constants(&doc);
        let typedefs = typedefs(&doc);
        let mut bases = Vec::new();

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
                        let members: Vec<MemberDef> = children(node, "member")
                            .filter_map(|c| {
                                let mut member = member(c, &consts, &mut schema.warnings)?;
                                let place = (c, name.as_str());
                                expand(
                                    &mut member,
                                    &typedefs,
                                    &consts,
                                    place,
                                    &mut schema.warnings,
                                );
                                Some(member)
                            })
                            .collect();
                        let base = attr_trimmed(node, "baseType");
                        let fq = scoped_name(node, &name);
                        let def = StructDef {
                            name: fq.clone(),
                            members,
                        };
                        if let Some(base) = base {
                            bases.push((fq.clone(), name.clone(), base));
                        }
                        schema.structs.insert(fq, def.clone());
                        schema.structs.entry(name).or_insert(def);
                    }
                }
                "union" | "valuetype" | "bitmask" | "bitset" => {
                    let kind = node.tag_name().name();
                    let name = attr_trimmed(node, "name").unwrap_or_default();
                    schema.warnings.push(format!(
                        "line {}: {kind} '{name}' is not supported and was skipped",
                        line(node)
                    ));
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

        schema.inherit_members(&bases);
        let domains_id = schema.domain_id;

        // 2. Parse XML-App-Creation <domain_participant> -> <publisher>/<data_writer> & <subscriber>/<data_reader>
        for part in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "domain_participant")
        {
            if let Some(id) = attr_trimmed(part, "domain_id").and_then(|v| v.parse().ok()) {
                schema.domain_id = id;
            }
            let topic_type = |topic: &str| schema.topics.get(topic).cloned();
            let writers = bindings(part, WRITERS, &topic_type, &schema.qos_profiles);
            let readers = bindings(part, READERS, &topic_type, &schema.qos_profiles);
            for (all, found) in [
                (&mut schema.writers, writers),
                (&mut schema.readers, readers),
            ] {
                for binding in found {
                    all.insert(binding.name.clone(), binding.clone());
                    all.entry(leaf(&binding.name).to_owned()).or_insert(binding);
                }
            }
        }
        schema.participants = participants(&doc, &schema, domains_id);

        Ok(schema)
    }

    /// Puts the members of base types first, as they are on the wire.
    fn inherit_members(&mut self, bases: &[(String, String, String)]) {
        let base_of = |name: &str| bases.iter().find(|(full, _, _)| full == name);
        let mut whole = Vec::new();
        for (full, short, base) in bases {
            let mut members = Vec::new();
            let mut next = Some(base.clone());
            let mut seen = vec![full.clone()];
            while let Some(name) = next.take() {
                let Some(def) = self.resolve_struct(&name) else {
                    self.warnings
                        .push(format!("base type '{name}' of '{full}' is not defined"));
                    break;
                };
                if seen.contains(&def.name) {
                    break;
                }
                seen.push(def.name.clone());
                members.splice(0..0, def.members.iter().cloned());
                next = base_of(&def.name).map(|(_, _, base)| base.clone());
            }
            if let Some(own) = self.structs.get(full) {
                members.extend(own.members.iter().cloned());
            }
            whole.push((full, short, members));
        }
        for (full, short, members) in whole {
            for key in [full, short] {
                if let Some(def) = self.structs.get_mut(key).filter(|def| def.name == *full) {
                    def.members.clone_from(&members);
                }
            }
        }
    }

    /// Everything that is needed to encode this type is defined.
    pub fn check_usable(&self, type_name: &str) -> Result<()> {
        self.validate_type(type_name)?;
        let mut open = vec![type_name];
        let mut seen = std::collections::HashSet::new();
        while let Some(name) = open.pop() {
            let Some(def) = self.resolve_struct(name) else {
                return Err(Error::Config(format!("type '{name}' is not defined")));
            };
            if !seen.insert(def.name.as_str()) {
                continue;
            }
            for member in def.members.iter().filter(|m| m.kind == "nonBasic") {
                let target = member.non_basic.as_deref().unwrap_or_default();
                if self.resolve_struct(target).is_some() {
                    open.push(target);
                } else if self.resolve_enum(target).is_none() {
                    return Err(Error::Config(format!(
                        "field '{}.{}' uses type '{target}', which is not defined",
                        def.name, member.name
                    )));
                }
            }
        }
        Ok(())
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

    /// The participant that has to be told apart from others. `None` if the schema has at most
    /// one: then its names are used whatever participant is asked for.
    fn participant(&self, name: &str) -> Result<Option<&ParticipantDef>> {
        if self.participants.len() < 2 {
            return Ok(None);
        }
        pick(
            &self.participants,
            |p| &p.name,
            name,
            "participant",
            "the XML",
        )
        .map(Some)
    }

    /// The writer of `participant` (`Library::Participant`). With several participants in the
    /// schema both have to be declared; otherwise this is [`Self::resolve_writer`].
    pub fn writer_in(&self, participant: &str, name: &str) -> Result<EndpointBinding> {
        match self.participant(participant)? {
            Some(p) => p.endpoint(&p.writers, name, "data writer"),
            None => Ok(self.resolve_writer(name)),
        }
    }

    /// Like [`Self::writer_in`], for a reader.
    pub fn reader_in(&self, participant: &str, name: &str) -> Result<EndpointBinding> {
        match self.participant(participant)? {
            Some(p) => p.endpoint(&p.readers, name, "data reader"),
            None => Ok(self.resolve_reader(name)),
        }
    }

    /// The domain that `participant` joins.
    pub fn domain_in(&self, participant: &str) -> Result<u16> {
        match self.participant(participant)? {
            Some(p) => p
                .domain
                .clone()
                .map_err(|why| Error::Config(format!("participant '{}': {why}", p.name))),
            None => Ok(self.domain_id),
        }
    }
}

impl ParticipantDef {
    fn endpoint(&self, all: &[EndpointBinding], name: &str, kind: &str) -> Result<EndpointBinding> {
        let place = format!("participant '{}'", self.name);
        pick(all, |b| &b.name, name, kind, &place).cloned()
    }
}

pub(crate) fn leaf(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// The item with this full name, or the only one with this short name.
fn pick<'a, T>(
    all: &'a [T],
    name_of: impl Fn(&T) -> &str,
    wanted: &str,
    kind: &str,
    place: &str,
) -> Result<&'a T> {
    let wanted = wanted.trim();
    let mut found: Vec<&T> = all.iter().filter(|x| name_of(x) == wanted).collect();
    if found.is_empty() {
        found = all.iter().filter(|x| leaf(name_of(x)) == wanted).collect();
    }
    if let [one] = found[..] {
        return Ok(one);
    }
    let problem = if found.is_empty() {
        format!("no {kind}")
    } else {
        format!("several {kind}s")
    };
    let mut known: Vec<&str> = all.iter().map(name_of).collect();
    known.sort_unstable();
    let known = if known.is_empty() {
        "none".to_owned()
    } else {
        known.join(", ")
    };
    Err(Error::Config(format!(
        "{problem} '{wanted}' in {place}; it has: {known}"
    )))
}

type Node<'a> = roxmltree::Node<'a, 'a>;

/// The tags of a group and of the entities in it.
const WRITERS: (&str, &str) = ("publisher", "data_writer");
const READERS: (&str, &str) = ("subscriber", "data_reader");

pub(crate) fn children<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
    tag: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == tag)
}

/// The writers or readers declared directly in a participant.
fn bindings(
    participant: roxmltree::Node<'_, '_>,
    (group_tag, tag): (&'static str, &'static str),
    topic_type: &dyn Fn(&str) -> Option<String>,
    profiles: &HashMap<String, QosSpec>,
) -> Vec<EndpointBinding> {
    let mut out = Vec::new();
    for group in children(participant, group_tag) {
        let group_name = attr_trimmed(group, "name").unwrap_or_default();
        let group_qos = parse_qos_node(group);
        for entity in children(group, tag) {
            let Some(name) = attr_trimmed(entity, "name") else {
                continue;
            };
            let topic = attr_trimmed(entity, "topic_ref").unwrap_or_else(|| name.clone());
            out.push(EndpointBinding {
                name: if group_name.is_empty() {
                    name
                } else {
                    format!("{group_name}::{name}")
                },
                type_name: topic_type(&topic).unwrap_or_else(|| topic.clone()),
                topic,
                qos: merge_qos(&group_qos, entity, profiles),
            });
        }
    }
    out
}

/// Every named element with this tag, as `Library::Name`.
fn in_libraries<'a>(
    doc: &'a roxmltree::Document<'a>,
    tag: &str,
    library_tag: &str,
) -> Vec<(String, Node<'a>)> {
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == tag)
        .filter_map(|node| {
            let name = attr_trimmed(node, "name")?;
            let library = node
                .parent()
                .filter(|p| p.tag_name().name() == library_tag)
                .and_then(|p| attr_trimmed(p, "name"));
            let full = library.map_or(name.clone(), |library| format!("{library}::{name}"));
            Some((full, node))
        })
        .collect()
}

/// `node` and what it inherits from through `base_name`, nearest first.
fn with_bases<'a>(node: Node<'a>, all: &[(String, Node<'a>)], kind: &str) -> Vec<Node<'a>> {
    let mut chain = vec![node];
    while let Some(base) = attr_trimmed(chain[chain.len() - 1], "base_name") {
        match pick(all, |(name, _)| name, &base, kind, "the XML") {
            Ok((_, base)) if !chain.contains(base) => chain.push(*base),
            _ => break,
        }
    }
    chain
}

/// The first of these elements that has the attribute says what it is.
pub(crate) fn first_attr(chain: &[Node<'_>], name: &str) -> Option<String> {
    chain.iter().find_map(|node| attr_trimmed(*node, name))
}

fn domain_number(text: &str) -> std::result::Result<u16, String> {
    text.parse()
        .map_err(|_| format!("domain_id '{text}' is not a domain number"))
}

/// Reads every participant by itself: its own domain, the topics of that domain, and only its
/// own writers and readers. `default_domain` is for one that names no domain at all.
fn participants(
    doc: &roxmltree::Document<'_>,
    schema: &DdsXmlSchema,
    default_domain: u16,
) -> Vec<ParticipantDef> {
    let all = in_libraries(doc, "domain_participant", "domain_participant_library");
    let domains = in_libraries(doc, "domain", "domain_library");
    // Also by full name, because two libraries may have a profile with the same short one.
    let mut profiles = schema.qos_profiles.clone();
    for (name, node) in in_libraries(doc, "qos_profile", "qos_library") {
        profiles.insert(name, parse_qos_node(node));
    }
    all.iter()
        .map(|(name, node)| {
            let chain = with_bases(*node, &all, "participant");
            let domain = first_attr(&chain, "domain_ref")
                .map(|wanted| pick(&domains, |(name, _)| name, &wanted, "domain", "the XML"));
            // Topics of the participant itself, then those of its domain, then any.
            let mut places = chain.clone();
            if let Some(Ok((_, node))) = &domain {
                places.extend(with_bases(*node, &domains, "domain"));
            }
            let domain = match (first_attr(&chain, "domain_id"), domain) {
                (Some(id), _) => domain_number(&id),
                (None, Some(Ok((_, node)))) => {
                    let chain = with_bases(*node, &domains, "domain");
                    first_attr(&chain, "domain_id").map_or(Ok(0), |id| domain_number(&id))
                }
                (None, Some(Err(Error::Config(why)))) => Err(why),
                (None, Some(Err(why))) => Err(why.to_string()),
                (None, None) => Ok(default_domain),
            };
            let topic_type = |topic: &str| {
                let mut topics = places.iter().flat_map(|place| children(*place, "topic"));
                topics
                    .find(|t| attr_trimmed(*t, "name").as_deref() == Some(topic))
                    .and_then(|t| {
                        attr_trimmed(t, "register_type_ref")
                            .or_else(|| attr_trimmed(t, "type_name"))
                    })
                    .or_else(|| schema.topics.get(topic).cloned())
            };
            let entities = |tags| {
                let mut out: Vec<EndpointBinding> = Vec::new();
                for part in &chain {
                    for binding in bindings(*part, tags, &topic_type, &profiles) {
                        // A nearer declaration replaces an inherited one.
                        if !out.iter().any(|b| b.name == binding.name) {
                            out.push(binding);
                        }
                    }
                }
                out
            };
            ParticipantDef {
                name: name.clone(),
                domain,
                writers: entities(WRITERS),
                readers: entities(READERS),
            }
        })
        .collect()
}

pub(crate) fn detect_format(source_name: &str, content: &str) -> SchemaFormat {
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

fn line(node: roxmltree::Node<'_, '_>) -> u32 {
    node.document().text_pos_at(node.range().start).row
}

/// `<const name="MAX" type="long" value="8"/>`, by short and full name.
fn constants(doc: &roxmltree::Document<'_>) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("const")) {
        let value = attr_trimmed(node, "value").and_then(|v| v.parse().ok());
        if let (Some(name), Some(value)) = (attr_trimmed(node, "name"), value) {
            out.insert(scoped_name(node, &name), value);
            out.entry(name).or_insert(value);
        }
    }
    out
}

fn typedefs<'a>(doc: &'a roxmltree::Document<'a>) -> HashMap<String, Node<'a>> {
    let mut out = HashMap::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("typedef")) {
        if let Some(name) = attr_trimmed(node, "name") {
            out.insert(scoped_name(node, &name), node);
            out.entry(name).or_insert(node);
        }
    }
    out
}

/// Elements of `3`, `2,3`, `MAX` or `(Module::MAX)`.
fn dimensions(text: &str, consts: &HashMap<String, usize>) -> Option<usize> {
    text.split(',').try_fold(1usize, |total, part| {
        let part = part.trim().trim_matches(['(', ')']).trim();
        let size = part.parse().ok().or_else(|| {
            let known = consts.get(part).or_else(|| consts.get(leaf(part)));
            known.copied()
        })?;
        total.checked_mul(size)
    })
}

/// A `<member>` or `<typedef>`, which describe a type the same way.
fn member(
    node: roxmltree::Node<'_, '_>,
    consts: &HashMap<String, usize>,
    warnings: &mut Vec<String>,
) -> Option<MemberDef> {
    let name = attr_trimmed(node, "name")?;
    let array = attr_trimmed(node, "arrayDimensions");
    let array_len = array.as_deref().and_then(|text| {
        let size = dimensions(text, consts);
        if size.is_none() {
            warnings.push(format!(
                "line {}: the array size '{text}' of '{name}' is not known, so it is read as one value",
                line(node)
            ));
        }
        size
    });
    Some(MemberDef {
        kind: attr_trimmed(node, "type").unwrap_or_else(|| "string".into()),
        non_basic: attr_trimmed(node, "nonBasicTypeName"),
        array_len,
        is_sequence: node.attribute("sequenceMaxLength").is_some(),
        name,
    })
}

/// Replaces the name of a typedef by what it stands for.
fn expand(
    member: &mut MemberDef,
    typedefs: &HashMap<String, Node<'_>>,
    consts: &HashMap<String, usize>,
    (node, owner): (roxmltree::Node<'_, '_>, &str),
    warnings: &mut Vec<String>,
) {
    // A typedef of a typedef ends; one of itself does not.
    for _ in 0..16 {
        let Some(target) = member.non_basic.as_deref() else {
            return;
        };
        let alias = typedefs
            .get(&scoped_name(node, target))
            .or_else(|| typedefs.get(target))
            .or_else(|| typedefs.get(leaf(target)));
        let Some(alias) = alias.and_then(|alias| self::member(*alias, consts, warnings)) else {
            return;
        };
        let nested = (member.is_sequence || member.array_len.is_some())
            && (alias.is_sequence || alias.array_len.is_some());
        if nested && (member.is_sequence || alias.is_sequence) {
            warnings.push(format!(
                "line {}: '{owner}.{}' is a sequence of sequences or arrays, which is not supported",
                line(node),
                member.name
            ));
            return;
        }
        member.array_len = match (member.array_len, alias.array_len) {
            (Some(a), Some(b)) => a.checked_mul(b),
            (a, b) => a.or(b),
        };
        member.is_sequence |= alias.is_sequence;
        member.kind = alias.kind;
        member.non_basic = alias.non_basic;
    }
}

pub(crate) fn attr_trimmed(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.attribute(name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub(crate) fn scoped_name(node: roxmltree::Node<'_, '_>, leaf: &str) -> String {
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

pub(crate) fn child_text(node: roxmltree::Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == tag)
        .and_then(|c| c.text())
        .map(|s| s.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `L::A` and `L::B` have equal names; `L::C` inherits from `L::B`.
    const TWINS: &str = r#"<dds>
      <types><struct name="T"/><struct name="U"/></types>
      <qos_library name="Q"><qos_profile name="Same"><datawriter_qos><reliability><kind>BEST_EFFORT_RELIABILITY_QOS</kind></reliability></datawriter_qos></qos_profile></qos_library>
      <qos_library name="Z"><qos_profile name="Same"><datawriter_qos><durability><kind>TRANSIENT_LOCAL_DURABILITY_QOS</kind></durability></datawriter_qos></qos_profile></qos_library>
      <domain_library name="D">
        <domain name="One" domain_id="1"><topic name="Top" register_type_ref="T"/></domain>
        <domain name="Two" domain_id="2"><topic name="Top" register_type_ref="U"/><topic name="Two" register_type_ref="U"/></domain>
        <domain name="Sub" base_name="D::Two"/>
      </domain_library>
      <domain_participant_library name="L">
        <domain_participant name="A" domain_ref="D::One">
          <publisher name="P"><data_writer name="W" topic_ref="Top"><datawriter_qos base_name="Q::Same"/></data_writer></publisher>
          <subscriber name="S"><data_reader name="R" topic_ref="Top"/><data_reader name="OnlyA" topic_ref="Top"/></subscriber>
        </domain_participant>
        <domain_participant name="B" domain_ref="D::Sub">
          <publisher name="P"><data_writer name="W" topic_ref="Top"><datawriter_qos base_name="Z::Same"/></data_writer></publisher>
          <publisher name="P2"><data_writer name="W" topic_ref="Two"/></publisher>
          <subscriber name="S"><data_reader name="R" topic_ref="Two"/></subscriber>
        </domain_participant>
        <domain_participant name="C" base_name="L::B" domain_id="3">
          <subscriber name="S"><data_reader name="R" topic_ref="Top"/></subscriber>
        </domain_participant>
        <domain_participant name="Lost" domain_ref="D::Nope"/>
      </domain_participant_library>
    </dds>"#;

    #[test]
    fn equal_names_are_resolved_inside_the_participant() {
        let schema = DdsXmlSchema::parse_str(TWINS).unwrap();
        let writer = |participant| {
            let w = schema.writer_in(participant, "P::W").unwrap();
            (w.topic, w.type_name, w.qos.reliability, w.qos.durability)
        };
        let reader = |participant| {
            let r = schema.reader_in(participant, "S::R").unwrap();
            (r.topic, r.type_name)
        };
        let (best, reliable) = (ReliabilityKind::BestEffort, ReliabilityKind::Reliable);
        let (volatile, local) = (DurabilityKind::Volatile, DurabilityKind::TransientLocal);
        let top = |t: &str| ("Top".to_owned(), t.to_owned());
        assert_eq!(writer("L::A"), ("Top".into(), "T".into(), best, volatile));
        for name in ["L::B", "B", " L::B ", "L::C"] {
            assert_eq!(writer(name), ("Top".into(), "U".into(), reliable, local));
        }
        assert_eq!(reader("L::A"), top("T"));
        assert_eq!(reader("L::B"), ("Two".into(), "U".into()));
        assert_eq!(reader("L::C"), top("U"));
        for (name, id) in [("L::A", 1), ("L::B", 2), ("L::C", 3)] {
            assert_eq!(schema.domain_in(name).unwrap(), id);
        }
        // A short name will do while it is the only one.
        assert_eq!(schema.writer_in("L::A", "W").unwrap().name, "P::W");
    }

    #[test]
    fn unknown_names_are_refused_with_the_ones_that_exist() {
        let schema = DdsXmlSchema::parse_str(TWINS).unwrap();
        let writer = |p: &str, name: &str| schema.writer_in(p, name).unwrap_err().to_string();
        let error = writer("L::X", "P::W");
        assert!(
            error.contains("no participant 'L::X' in the XML; it has: L::A, L::B, L::C, L::Lost"),
            "{error}"
        );
        assert!(schema.domain_in("").is_err());
        let error = writer("L::B", "P::X");
        assert!(
            error.contains("no data writer 'P::X' in participant 'L::B'; it has: P2::W, P::W"),
            "{error}"
        );
        assert!(writer("L::B", "W").contains("several data writers"));
        assert!(writer("L::Lost", "P::W").contains("it has: none"));
        // Declared, but in another participant.
        let error = schema.reader_in("L::B", "S::OnlyA").unwrap_err();
        assert!(error.to_string().contains("it has: S::R"), "{error}");
        let error = schema.domain_in("L::Lost").unwrap_err().to_string();
        assert!(
            error.contains("no domain 'D::Nope' in the XML; it has: D::One, D::Sub, D::Two"),
            "{error}"
        );
    }

    #[test]
    fn one_participant_or_none_accepts_any_name() {
        let head = r#"<dds><types><struct name="T"/></types><domain_library name="D"><domain name="D" domain_id="5"><topic name="Top" register_type_ref="T"/></domain></domain_library>"#;
        let one = r#"<domain_participant_library name="L"><domain_participant name="A" domain_ref="D::D"><publisher name="P"><data_writer name="W" topic_ref="Top"/></publisher></domain_participant></domain_participant_library>"#;
        for (body, topic) in [("", "W"), (one, "Top")] {
            let schema = DdsXmlSchema::parse_str(&format!("{head}{body}</dds>")).unwrap();
            for participant in ["L::A", "App::Node", ""] {
                assert_eq!(schema.domain_in(participant).unwrap(), 5);
                let writer = schema.writer_in(participant, "P::W").unwrap();
                assert_eq!(writer, schema.resolve_writer("P::W"));
                assert_eq!(writer.topic, topic);
                // The name of a topic instead of a reader.
                let reader = schema.reader_in(participant, "Top").unwrap();
                assert_eq!((&*reader.topic, &*reader.type_name), ("Top", "T"));
            }
        }
    }
}
