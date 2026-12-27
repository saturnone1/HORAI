//! QoS and topic documents, read together the way a DDS user keeps them: QoS profiles in one
//! file, topics and types in another, or everything in one.
//!
//! The result lists what the documents define and what is wrong with them, with the place. It is
//! enough to open a session without a participant, writer or reader in the documents: see
//! [`Catalog::plan`].

use std::collections::BTreeMap;

use serde::Serialize;
use sf_core::{Error, Result};

use crate::qos::{EndpointQos, Place};
use crate::xml_schema::{
    attr_trimmed, children, detect_format, first_attr, leaf, scoped_name, DdsXmlSchema,
    SchemaFormat,
};

type Node<'a> = roxmltree::Node<'a, 'a>;

#[derive(Debug, Clone)]
pub struct Document {
    /// File name; its extension tells the format.
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// What it is about cannot be used.
    Error,
    /// It can be used, but not everything the document says takes effect.
    Warning,
}

/// Something wrong in a document. `code` is stable and has its text in the UI; `message` says the
/// same in English.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub severity: Severity,
    pub code: &'static str,
    pub document: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub params: BTreeMap<&'static str, String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentInfo {
    pub name: String,
    pub format: &'static str,
    /// Nothing of an unreadable document is listed.
    pub readable: bool,
    pub topics: usize,
    pub types: usize,
    pub qos_profiles: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Domain {
    /// `Library::Domain`
    pub name: String,
    pub id: u16,
    pub document: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Topic {
    pub name: String,
    /// The struct it carries.
    #[serde(rename = "type")]
    pub type_name: String,
    /// Name the type has on the network; participants only match when it is the same.
    pub registered_type: String,
    /// `Library::Domain`, when it is part of one.
    pub domain: Option<String>,
    pub document: String,
    pub line: Option<u32>,
    /// Not in a document: offered because there is a type and no topic at all.
    pub suggested: bool,
    /// The type and everything in it is known.
    pub usable: bool,
    /// QoS a session gets when it names no profile, and where that comes from.
    pub publish: DefaultQos,
    pub subscribe: DefaultQos,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DefaultQos {
    pub from: QosOrigin,
    /// Name of the writer, reader or profile.
    pub name: Option<String>,
    pub qos: EndpointQos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QosOrigin {
    /// A writer or reader of the topic in a document.
    Endpoint,
    /// The profile marked with `is_default_qos`.
    DefaultProfile,
    /// The DDS specification.
    Dds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Endpoint {
    /// `Publisher::Writer`
    pub name: String,
    pub topic: String,
    /// The profile it refers to.
    pub qos_profile: Option<String>,
    pub qos: EndpointQos,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Participant {
    /// `Library::Participant`
    pub name: String,
    pub domain: Option<String>,
    pub domain_id: Option<u16>,
    pub document: String,
    pub writers: Vec<Endpoint>,
    pub readers: Vec<Endpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QosProfile {
    /// `Library::Profile`
    pub name: String,
    pub base: Option<String>,
    pub document: String,
    pub line: Option<u32>,
    pub is_default: bool,
    pub publish: EndpointQos,
    pub subscribe: EndpointQos,
}

/// What the documents define together.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Catalog {
    pub documents: Vec<DocumentInfo>,
    pub domains: Vec<Domain>,
    pub participants: Vec<Participant>,
    pub topics: Vec<Topic>,
    pub qos_profiles: Vec<QosProfile>,
    pub problems: Vec<Problem>,
    /// Types and enums of all documents.
    #[serde(skip)]
    pub schema: DdsXmlSchema,
}

/// One topic of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicPlan {
    pub topic: String,
    pub type_name: String,
    pub registered_type: String,
    pub publish: Option<EndpointQos>,
    pub subscribe: Option<EndpointQos>,
}

/// What a session asks for. `None` as profile means [`DefaultQos`], an empty one plain DDS.
#[derive(Debug, Clone, Default)]
pub struct TopicRequest {
    pub topic: String,
    /// Needed when the documents have no such topic.
    pub type_name: Option<String>,
    pub publish: bool,
    pub subscribe: bool,
    pub publish_profile: Option<String>,
    pub subscribe_profile: Option<String>,
}

/// Collects problems while the documents are read.
#[derive(Default)]
pub(crate) struct Problems {
    list: Vec<Problem>,
}

impl Problems {
    pub fn add(
        &mut self,
        severity: Severity,
        code: &'static str,
        place: &Place<'_>,
        params: &[(&'static str, &str)],
        message: String,
    ) {
        let problem = Problem {
            severity,
            code,
            document: place.document.to_owned(),
            line: place.line,
            column: place.column,
            params: params.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
            message,
        };
        // A profile is read once for each side and for each one based on it.
        if !self.list.contains(&problem) {
            self.list.push(problem);
        }
    }

    fn error(
        &mut self,
        code: &'static str,
        place: &Place<'_>,
        params: &[(&'static str, &str)],
        message: String,
    ) {
        self.add(Severity::Error, code, place, params, message);
    }
}

/// A named element of any document.
#[derive(Clone, Copy)]
struct Item<'a> {
    document: &'a str,
    node: Node<'a>,
}

/// By `Library::Name`, in document order.
struct Items<'a> {
    kind: &'static str,
    all: Vec<(String, Item<'a>)>,
}

impl<'a> Item<'a> {
    fn place(&self) -> Place<'a> {
        Place::of(self.document, self.node)
    }
}

impl<'a> Items<'a> {
    fn collect(
        parsed: &'a [(&'a str, roxmltree::Document<'a>)],
        kind: &'static str,
        tag: &str,
        library_tag: &str,
        problems: &mut Problems,
    ) -> Self {
        let mut all: Vec<(String, Item<'a>)> = Vec::new();
        for (document, xml) in parsed {
            for node in xml.descendants().filter(|n| n.has_tag_name(tag)) {
                let item = Item { document, node };
                let Some(name) = attr_trimmed(node, "name") else {
                    let message = format!("a {kind} has no name");
                    problems.error("missing_name", &item.place(), &[("kind", kind)], message);
                    continue;
                };
                let library = node
                    .parent()
                    .filter(|p| p.has_tag_name(library_tag))
                    .and_then(|p| attr_trimmed(p, "name"));
                let full = library.map_or(name.clone(), |library| format!("{library}::{name}"));
                if all.iter().any(|(known, _)| *known == full) {
                    let message =
                        format!("{kind} '{full}' is defined twice; the first one is used");
                    let params = [("kind", kind), ("name", full.as_str())];
                    problems.error("duplicate", &item.place(), &params, message);
                    continue;
                }
                all.push((full, item));
            }
        }
        Self { kind, all }
    }

    /// By full name, or by the short one if only one has it. `library` is looked in first.
    fn find(&self, wanted: &str, library: Option<&str>) -> Option<&(String, Item<'a>)> {
        let near = library.map(|library| format!("{library}::{wanted}"));
        let exact = |name: &str| self.all.iter().find(|(known, _)| known == name);
        if let Some(found) = near.as_deref().and_then(exact).or_else(|| exact(wanted)) {
            return Some(found);
        }
        let mut short = self.all.iter().filter(|(known, _)| leaf(known) == wanted);
        short.next().filter(|_| short.next().is_none())
    }

    /// `item` and what it is based on, nearest first.
    fn chain(&self, name: &str, item: Item<'a>, problems: &mut Problems) -> Vec<Item<'a>> {
        let mut names = vec![name.to_owned()];
        let mut chain = vec![item];
        loop {
            let last = chain[chain.len() - 1];
            let Some(base) = attr_trimmed(last.node, "base_name") else {
                return chain;
            };
            let library = names[names.len() - 1].rsplit_once("::").map(|(l, _)| l);
            let Some((full, item)) = self.find(&base, library) else {
                self.unknown(&base, &last.place(), problems);
                return chain;
            };
            if names.contains(full) {
                let message = format!("{} '{name}' is based on itself", self.kind);
                let params = [("kind", self.kind), ("name", name)];
                problems.error("based_on_itself", &last.place(), &params, message);
                return chain;
            }
            names.push(full.clone());
            chain.push(*item);
        }
    }

    fn unknown(&self, name: &str, place: &Place<'_>, problems: &mut Problems) {
        let message = format!("there is no {} '{name}' in the documents", self.kind);
        let params = [("kind", self.kind), ("name", name)];
        problems.error("unknown_reference", place, &params, message);
    }
}

/// The line in a message of the IDL and `.msg` parsers.
fn line_in(message: &str) -> Option<u32> {
    let rest = &message[message.find("line ")? + 5..];
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

fn library_of(name: &str) -> Option<&str> {
    name.rsplit_once("::").map(|(library, _)| library)
}

impl Catalog {
    /// Never fails: what cannot be read becomes a [`Problem`].
    pub fn read(documents: &[Document]) -> Self {
        let mut problems = Problems::default();
        let mut catalog = Self::default();
        let mut schema = DdsXmlSchema::default();
        let mut parsed: Vec<(&str, roxmltree::Document<'_>)> = Vec::new();
        for document in documents {
            let name = document.name.as_str();
            let content = document.content.trim_start_matches('\u{feff}');
            let format = detect_format(name, content);
            let mut info = DocumentInfo {
                name: name.to_owned(),
                format: format.as_str(),
                readable: false,
                topics: 0,
                types: 0,
                qos_profiles: 0,
            };
            if let Some(types) = read_types(name, content, format, &mut problems, &mut parsed) {
                info.readable = true;
                info.types = types
                    .structs
                    .iter()
                    .filter(|(key, def)| **key == def.name)
                    .count();
                merge_types(&mut schema, types, name, &mut problems);
            }
            catalog.documents.push(info);
        }
        catalog.schema = schema;
        catalog.read_entities(&parsed, &mut problems);
        catalog.check_types(&parsed, &mut problems);
        catalog.suggest_topics();
        for info in &mut catalog.documents {
            let topics = catalog.topics.iter();
            info.topics = topics.filter(|t| t.document == info.name).count();
            let profiles = catalog.qos_profiles.iter();
            info.qos_profiles = profiles.filter(|p| p.document == info.name).count();
            let entities = catalog.domains.iter().any(|d| d.document == info.name)
                || catalog.participants.iter().any(|p| p.document == info.name);
            if info.readable && info.topics + info.types + info.qos_profiles == 0 && !entities {
                let place = Place::document(&info.name);
                let message = "no type, topic or QoS profile in this document".to_owned();
                problems.error("nothing_found", &place, &[], message);
            }
        }
        problems
            .list
            .sort_by_key(|p| (p.severity == Severity::Warning, p.document.clone(), p.line));
        catalog.problems = problems.list;
        catalog
    }

    fn read_entities<'a>(
        &mut self,
        parsed: &'a [(&'a str, roxmltree::Document<'a>)],
        problems: &mut Problems,
    ) {
        let profiles = Items::collect(
            parsed,
            "qos_profile",
            "qos_profile",
            "qos_library",
            problems,
        );
        for (name, item) in &profiles.all {
            let chain = profiles.chain(name, *item, problems);
            let base = attr_trimmed(item.node, "base_name");
            let is_default = attr_trimmed(item.node, "is_default_qos").is_some_and(|v| v == "true");
            let mut read = |publish| {
                let qos = profile_qos(&chain, publish, problems);
                qos.check(&item.place(), problems);
                qos
            };
            self.qos_profiles.push(QosProfile {
                name: name.clone(),
                base,
                document: item.document.to_owned(),
                line: item.place().line,
                is_default,
                publish: read(true),
                subscribe: read(false),
            });
        }

        let domains = Items::collect(parsed, "domain", "domain", "domain_library", problems);
        for (name, item) in &domains.all {
            let chain = domains.chain(name, *item, problems);
            let nodes: Vec<Node<'a>> = chain.iter().map(|i| i.node).collect();
            let id = first_attr(&nodes, "domain_id");
            let id = id.map_or(Some(0), |id| domain_id(&id, &item.place(), problems));
            self.domains.push(Domain {
                name: name.clone(),
                id: id.unwrap_or_default(),
                document: item.document.to_owned(),
            });
            for topic in topics_in(&chain) {
                self.add_topic(topic, Some(name), &nodes, problems);
            }
        }

        let kind = "domain_participant";
        let participants =
            Items::collect(parsed, kind, kind, "domain_participant_library", problems);
        // Topics outside of any domain, such as those of a participant.
        for (document, xml) in parsed {
            for node in xml.descendants().filter(|n| n.has_tag_name("topic")) {
                let in_domain = node.parent().is_some_and(|p| p.has_tag_name("domain"));
                if !in_domain {
                    let around: Vec<Node<'a>> = node.ancestors().skip(1).collect();
                    self.add_topic(Item { document, node }, None, &around, problems);
                }
            }
        }
        for (name, item) in &participants.all {
            let chain = participants.chain(name, *item, problems);
            let nodes: Vec<Node<'a>> = chain.iter().map(|i| i.node).collect();
            let domain = first_attr(&nodes, "domain_ref").and_then(|wanted| {
                let found = domains.find(&wanted, library_of(name));
                if found.is_none() {
                    domains.unknown(&wanted, &item.place(), problems);
                }
                found.map(|(name, _)| name.clone())
            });
            let id = first_attr(&nodes, "domain_id")
                .and_then(|id| domain_id(&id, &item.place(), problems));
            let of_domain = |domain: &String| self.domains.iter().find(|d| d.name == *domain);
            let id = id.or_else(|| domain.as_ref().and_then(of_domain).map(|d| d.id));
            let mut endpoints =
                |publish| self.endpoints(&chain, publish, domain.as_deref(), &profiles, problems);
            let (writers, readers) = (endpoints(true), endpoints(false));
            self.participants.push(Participant {
                name: name.clone(),
                domain,
                domain_id: id,
                document: item.document.to_owned(),
                writers,
                readers,
            });
        }
        for index in 0..self.topics.len() {
            let publish = self.default_qos(&self.topics[index], true);
            let subscribe = self.default_qos(&self.topics[index], false);
            self.topics[index].publish = publish;
            self.topics[index].subscribe = subscribe;
        }
    }

    fn add_topic(
        &mut self,
        item: Item<'_>,
        domain: Option<&String>,
        around: &[Node<'_>],
        problems: &mut Problems,
    ) {
        let place = item.place();
        let Some(name) = attr_trimmed(item.node, "name") else {
            let message = "a topic has no name".to_owned();
            problems.error("missing_name", &place, &[("kind", "topic")], message);
            return;
        };
        let type_ref = attr_trimmed(item.node, "register_type_ref")
            .or_else(|| attr_trimmed(item.node, "type_name"))
            .or_else(|| attr_trimmed(item.node, "type_ref"));
        let Some(registered) = type_ref else {
            let message = format!("topic '{name}' names no type");
            problems.error("topic_without_type", &place, &[("name", &name)], message);
            return;
        };
        // `<register_type name="Registered" type_ref="Module::Struct"/>` next to the topic.
        let declared = around
            .iter()
            .flat_map(|node| children(*node, "register_type"))
            .find(|t| attr_trimmed(*t, "name").as_deref() == Some(&registered))
            .and_then(|t| attr_trimmed(t, "type_ref"));
        let type_name = declared.unwrap_or_else(|| registered.clone());
        let known = self.schema.resolve_struct(&type_name);
        if known.is_none() {
            let message =
                format!("topic '{name}' uses type '{type_name}', which no document defines");
            let params = [("name", name.as_str()), ("type", type_name.as_str())];
            problems.error("unknown_type", &place, &params, message);
        }
        let known_twice = self
            .topics
            .iter()
            .any(|t| t.name == name && t.domain.as_ref() == domain);
        if known_twice {
            let message = format!("topic '{name}' is defined twice; the first one is used");
            let params = [("kind", "topic"), ("name", name.as_str())];
            problems.error("duplicate", &place, &params, message);
            return;
        }
        self.topics.push(Topic {
            type_name: known.map_or(type_name, |def| def.name.clone()),
            registered_type: registered,
            name,
            domain: domain.cloned(),
            document: item.document.to_owned(),
            line: place.line,
            suggested: false,
            usable: known.is_some(),
            publish: DefaultQos::dds(true),
            subscribe: DefaultQos::dds(false),
        });
    }

    /// The writers or readers of a participant, with their QoS.
    fn endpoints(
        &self,
        chain: &[Item<'_>],
        publish: bool,
        domain: Option<&str>,
        profiles: &Items<'_>,
        problems: &mut Problems,
    ) -> Vec<Endpoint> {
        let (group_tag, tag, group_qos, own_qos) = if publish {
            (
                "publisher",
                "data_writer",
                "publisher_qos",
                "datawriter_qos",
            )
        } else {
            (
                "subscriber",
                "data_reader",
                "subscriber_qos",
                "datareader_qos",
            )
        };
        let mut out: Vec<Endpoint> = Vec::new();
        for part in chain {
            for group in children(part.node, group_tag) {
                let group_name = attr_trimmed(group, "name");
                for node in children(group, tag) {
                    let item = Item {
                        document: part.document,
                        node,
                    };
                    let place = item.place();
                    let Some(name) = attr_trimmed(node, "name") else {
                        let message = format!("a {tag} has no name");
                        problems.error("missing_name", &place, &[("kind", tag)], message);
                        continue;
                    };
                    let topic = attr_trimmed(node, "topic_ref").unwrap_or_else(|| name.clone());
                    let known = self.topics.iter().any(|t| {
                        t.name == topic && (t.domain.is_none() || t.domain.as_deref() == domain)
                    });
                    if !known {
                        let message = format!(
                            "'{name}' uses topic '{topic}', which its domain does not have"
                        );
                        let params = [("name", name.as_str()), ("topic", topic.as_str())];
                        problems.error("unknown_topic", &place, &params, message);
                    }
                    let mut qos = EndpointQos::default_for(publish);
                    let mut profile = None;
                    // A profile for the group brings its partition, one for the entity the rest.
                    for (holder, qos_tag) in [(group, group_qos), (node, own_qos)] {
                        let own: Vec<_> = children(holder, qos_tag).collect();
                        let base = attr_trimmed(holder, "base_name")
                            .or_else(|| own.iter().find_map(|q| attr_trimmed(*q, "base_name")));
                        if let Some(wanted) = base.filter(|_| holder != group || !own.is_empty()) {
                            match profiles.find(&wanted, None) {
                                Some((full, found)) => {
                                    let chain = profiles.chain(full, *found, problems);
                                    qos = profile_qos(&chain, publish, problems);
                                    profile = Some(full.clone());
                                }
                                None => profiles.unknown(&wanted, &place, problems),
                            }
                        }
                        for inline in own {
                            qos.apply(inline, part.document, problems);
                        }
                    }
                    qos.check(&place, problems);
                    let name = group_name
                        .as_ref()
                        .map_or(name.clone(), |g| format!("{g}::{name}"));
                    if !out.iter().any(|known| known.name == name) {
                        out.push(Endpoint {
                            name,
                            topic,
                            qos_profile: profile,
                            qos,
                        });
                    }
                }
            }
        }
        out
    }

    fn default_qos(&self, topic: &Topic, publish: bool) -> DefaultQos {
        let declared = self
            .participants
            .iter()
            .filter(|p| topic.domain.is_none() || p.domain == topic.domain)
            .flat_map(|p| if publish { &p.writers } else { &p.readers })
            .find(|endpoint| endpoint.topic == topic.name);
        if let Some(endpoint) = declared {
            return DefaultQos {
                from: QosOrigin::Endpoint,
                name: Some(endpoint.name.clone()),
                qos: endpoint.qos.clone(),
            };
        }
        let mut defaults = self.qos_profiles.iter().filter(|p| p.is_default);
        if let (Some(profile), None) = (defaults.next(), defaults.next()) {
            return DefaultQos {
                from: QosOrigin::DefaultProfile,
                name: Some(profile.name.clone()),
                qos: profile.side(publish).clone(),
            };
        }
        DefaultQos::dds(publish)
    }

    /// Reports what a type refers to without a definition, and types that cannot be encoded.
    fn check_types(&mut self, parsed: &[(&str, roxmltree::Document<'_>)], problems: &mut Problems) {
        let mut places: BTreeMap<String, Place<'_>> = BTreeMap::new();
        for (document, xml) in parsed {
            for node in xml.descendants().filter(|n| n.has_tag_name("struct")) {
                let Some(name) = attr_trimmed(node, "name") else {
                    continue;
                };
                let name = scoped_name(node, &name);
                let place = Place::of(document, node);
                let key = children(node, "member")
                    .find(|m| attr_trimmed(*m, "key").is_some_and(|v| v == "true"));
                if let Some(key) = key {
                    keys_ignored(&Place::of(document, key), &name, problems);
                }
                places.entry(name).or_insert(place);
            }
        }
        let mut unusable = Vec::new();
        let mut names: Vec<_> = self.schema.structs.iter().collect();
        names.sort_by_key(|(key, _)| *key);
        for (_, def) in names.into_iter().filter(|(key, def)| **key == def.name) {
            let place = places.get(&def.name);
            let nowhere = Place::document("");
            let place = place.unwrap_or(&nowhere);
            for member in def.members.iter().filter(|m| m.kind == "nonBasic") {
                let target = member.non_basic.as_deref().unwrap_or_default();
                let known = self.schema.resolve_struct(target).is_some()
                    || self.schema.resolve_enum(target).is_some();
                if !known {
                    let field = format!("{}.{}", def.name, member.name);
                    let message =
                        format!("field '{field}' uses type '{target}', which no document defines");
                    let params = [("name", field.as_str()), ("type", target)];
                    problems.error("unknown_field_type", place, &params, message);
                }
            }
            if let Err(why) = self.schema.check_usable(&def.name) {
                if self.schema.validate_type(&def.name).is_err() {
                    let message = why.to_string();
                    let params = [("name", def.name.as_str())];
                    problems.error("recursive_type", place, &params, message);
                }
                unusable.push(def.name.clone());
            }
        }
        for topic in &mut self.topics {
            topic.usable &= !unusable.contains(&topic.type_name);
        }
    }

    /// With types but without any topic, each type that is not only a part of another one is
    /// offered as a topic of the same name.
    fn suggest_topics(&mut self) {
        if !self.topics.is_empty() {
            return;
        }
        let structs = &self.schema.structs;
        let parts: Vec<&str> = structs
            .values()
            .flat_map(|def| &def.members)
            .filter_map(|m| self.schema.resolve_struct(m.non_basic.as_deref()?))
            .map(|def| def.name.as_str())
            .collect();
        let mut names: Vec<&String> = structs
            .iter()
            .filter(|(key, def)| **key == def.name && !parts.contains(&def.name.as_str()))
            .map(|(name, _)| name)
            .collect();
        names.sort();
        let topics: Vec<Topic> = names
            .into_iter()
            .map(|type_name| Topic {
                name: leaf(type_name).to_owned(),
                type_name: type_name.clone(),
                registered_type: type_name.clone(),
                domain: None,
                document: String::new(),
                line: None,
                suggested: true,
                usable: self.schema.check_usable(type_name).is_ok(),
                publish: DefaultQos::dds(true),
                subscribe: DefaultQos::dds(false),
            })
            .collect();
        for mut topic in topics {
            topic.publish = self.default_qos(&topic, true);
            topic.subscribe = self.default_qos(&topic, false);
            self.topics.push(topic);
        }
    }

    /// The topic with this name, that of `domain` first.
    pub fn topic(&self, name: &str, domain: u16) -> Option<&Topic> {
        let in_domain = |t: &&Topic| {
            let mut domains = self.domains.iter();
            domains.any(|d| d.id == domain && Some(&d.name) == t.domain.as_ref())
        };
        let named = || self.topics.iter().filter(|t| t.name == name);
        named()
            .find(in_domain)
            .or_else(|| named().find(|t| t.domain.is_none()))
            .or_else(|| named().next())
    }

    /// Prepares the entities of a session, whether or not the documents declare them.
    pub fn plan(&self, domain: u16, request: &TopicRequest) -> Result<TopicPlan> {
        let name = request.topic.trim();
        if name.is_empty() {
            return Err(Error::Config("a topic needs a name".into()));
        }
        if !request.publish && !request.subscribe {
            return Err(Error::Config(format!(
                "topic '{name}' is neither published nor subscribed"
            )));
        }
        let found = self.topic(name, domain);
        let wanted = request.type_name.as_deref().map(str::trim);
        let type_name = match (wanted.filter(|t| !t.is_empty()), found) {
            (Some(wanted), _) => wanted,
            (None, Some(topic)) => &topic.type_name,
            (None, None) => {
                let mut known: Vec<&str> = self.topics.iter().map(|t| t.name.as_str()).collect();
                known.sort_unstable();
                known.dedup();
                return Err(Error::Config(format!(
                    "the documents have no topic '{name}'; they have: {}",
                    known.join(", ")
                )));
            }
        };
        let Some(def) = self.schema.resolve_struct(type_name) else {
            return Err(Error::Config(format!(
                "topic '{name}' uses type '{type_name}', which no document defines"
            )));
        };
        self.schema.check_usable(&def.name)?;
        let qos = |publish: bool, wanted: Option<&str>| match (wanted, found) {
            (None, Some(topic)) => Ok(topic.side(publish).qos.clone()),
            (None | Some(""), _) => Ok(EndpointQos::default_for(publish)),
            (Some(wanted), _) => {
                let exact = self.qos_profiles.iter().find(|p| p.name == wanted);
                let mut short = self.qos_profiles.iter().filter(|p| leaf(&p.name) == wanted);
                let short = short.next().filter(|_| short.next().is_none());
                exact.or(short).map_or_else(
                    || {
                        Err(Error::Config(format!(
                            "the documents have no QoS profile '{wanted}'"
                        )))
                    },
                    |profile| Ok(profile.side(publish).clone()),
                )
            }
        };
        let side = |wanted: bool, publish: bool, profile: &Option<String>| {
            wanted.then(|| qos(publish, profile.as_deref())).transpose()
        };
        Ok(TopicPlan {
            topic: name.to_owned(),
            // The name on the network is the documents' own only for their own type.
            registered_type: found
                .filter(|topic| topic.type_name == def.name)
                .map_or_else(|| def.name.clone(), |topic| topic.registered_type.clone()),
            type_name: def.name.clone(),
            publish: side(request.publish, true, &request.publish_profile)?,
            subscribe: side(request.subscribe, false, &request.subscribe_profile)?,
        })
    }
}

impl Topic {
    fn side(&self, publish: bool) -> &DefaultQos {
        if publish {
            &self.publish
        } else {
            &self.subscribe
        }
    }
}

impl QosProfile {
    fn side(&self, publish: bool) -> &EndpointQos {
        if publish {
            &self.publish
        } else {
            &self.subscribe
        }
    }
}

impl DefaultQos {
    fn dds(publish: bool) -> Self {
        Self {
            from: QosOrigin::Dds,
            name: None,
            qos: EndpointQos::default_for(publish),
        }
    }
}

fn domain_id(text: &str, place: &Place<'_>, problems: &mut Problems) -> Option<u16> {
    // The ports of RTPS leave room for 0 to 232.
    let id = text.parse().ok().filter(|id| *id <= 232);
    if id.is_none() {
        let message = format!("'{text}' is not a domain ID (0 to 232)");
        problems.error("invalid_domain_id", place, &[("value", text)], message);
    }
    id
}

/// Topics of a domain and of what it is based on; a nearer one hides one with the same name.
fn topics_in<'a>(chain: &[Item<'a>]) -> Vec<Item<'a>> {
    let mut out: Vec<Item<'a>> = Vec::new();
    for (depth, part) in chain.iter().enumerate() {
        for node in children(part.node, "topic") {
            let name = node.attribute("name");
            // Twice in the same element is an error, reported when it is added.
            if depth == 0 || !out.iter().any(|t| t.node.attribute("name") == name) {
                out.push(Item {
                    document: part.document,
                    node,
                });
            }
        }
    }
    out
}

/// QoS of one side of a profile; the most basic profile is applied first.
fn profile_qos(chain: &[Item<'_>], publish: bool, problems: &mut Problems) -> EndpointQos {
    let tags = if publish {
        ["publisher_qos", "datawriter_qos"]
    } else {
        ["subscriber_qos", "datareader_qos"]
    };
    let mut qos = EndpointQos::default_for(publish);
    for part in chain.iter().rev() {
        for tag in tags {
            for node in children(part.node, tag) {
                if node.has_attribute("topic_filter") {
                    let place = Place::of(part.document, node);
                    let message = "QoS for topics by name pattern is not used".to_owned();
                    let severity = Severity::Warning;
                    problems.add(severity, "topic_filter_ignored", &place, &[], message);
                    continue;
                }
                qos.apply(node, part.document, problems);
            }
        }
    }
    qos
}

fn keys_ignored(place: &Place<'_>, type_name: &str, problems: &mut Problems) {
    let message = format!("'{type_name}' has a key; all its samples are treated as one instance");
    let params = [("name", type_name)];
    problems.add(Severity::Warning, "keys_ignored", place, &params, message);
}

/// The types of one document. XML is kept in `parsed` for the entities.
fn read_types<'a>(
    name: &'a str,
    content: &'a str,
    format: SchemaFormat,
    problems: &mut Problems,
    parsed: &mut Vec<(&'a str, roxmltree::Document<'a>)>,
) -> Option<DdsXmlSchema> {
    if content.trim().is_empty() {
        let message = "the document is empty".to_owned();
        problems.error("empty_document", &Place::document(name), &[], message);
        return None;
    }
    if format == SchemaFormat::Xml {
        let xml = match roxmltree::Document::parse(content) {
            Ok(xml) => xml,
            Err(e) => {
                let place = Place {
                    document: name,
                    line: Some(e.pos().row),
                    column: Some(e.pos().col),
                };
                let detail = e.to_string();
                let message = format!("this is not valid XML: {detail}");
                problems.error("invalid_xml", &place, &[("detail", &detail)], message);
                return None;
            }
        };
        let root = xml.root_element();
        // `<types>` alone is a common way to keep only types.
        if !["dds", "types"].contains(&root.tag_name().name()) {
            let tag = root.tag_name().name();
            let message = format!("this XML is not a DDS document: it starts with <{tag}>");
            let place = Place::of(name, root);
            problems.error("not_a_dds_document", &place, &[("tag", tag)], message);
            return None;
        }
        let types = DdsXmlSchema::parse_str(content);
        parsed.push((name, xml));
        let types = types.ok()?;
        parser_notes(name, &types.warnings, problems);
        return Some(types);
    }
    match DdsXmlSchema::parse_schema(name, content) {
        Ok(types) => {
            parser_notes(name, &types.warnings, problems);
            Some(types)
        }
        Err(e) => {
            let detail = match e {
                Error::Config(detail) => detail,
                e => e.to_string(),
            };
            let place = Place {
                document: name,
                line: line_in(&detail),
                column: None,
            };
            let code = if format == SchemaFormat::Idl {
                "invalid_idl"
            } else {
                "invalid_msg"
            };
            let message = format!("this {} cannot be read: {detail}", format.as_str());
            problems.error(code, &place, &[("detail", &detail)], message);
            None
        }
    }
}

/// Notes of the type parsers, which carry their line in the text.
fn parser_notes(document: &str, notes: &[String], problems: &mut Problems) {
    for note in notes {
        let place = Place {
            document,
            line: line_in(note),
            column: None,
        };
        let text = note
            .strip_prefix("line ")
            .and_then(|rest| rest.split_once(": "))
            .map_or(note.as_str(), |(_, text)| text);
        if let Some(rest) = text.strip_prefix("@key on ") {
            let what = rest.split(" is not").next().unwrap_or(rest);
            keys_ignored(&place, what, problems);
            continue;
        }
        let params = [("detail", text)];
        problems.add(
            Severity::Warning,
            "type_note",
            &place,
            &params,
            text.to_owned(),
        );
    }
}

/// Adds the types of one document to those of the others.
fn merge_types(
    all: &mut DdsXmlSchema,
    types: DdsXmlSchema,
    document: &str,
    problems: &mut Problems,
) {
    let mut twice = Vec::new();
    // Full names first: a short alias must not hide the type that really has this name.
    let (full, short): (Vec<_>, Vec<_>) = types
        .structs
        .into_iter()
        .partition(|(key, def)| *key == def.name);
    for (key, def) in full {
        match all.structs.get(&key) {
            Some(known) if known.name == key && *known != def => twice.push(key),
            Some(known) if known.name == key => {}
            _ => {
                all.structs.insert(key, def);
            }
        }
    }
    for (key, def) in short {
        all.structs.entry(key).or_insert(def);
    }
    let (full, short): (Vec<_>, Vec<_>) = types
        .enums
        .into_iter()
        .partition(|(key, def)| *key == def.name);
    for (key, def) in full {
        match all.enums.get(&key) {
            Some(known) if known.name == key && *known != def => twice.push(key),
            Some(known) if known.name == key => {}
            _ => {
                all.enums.insert(key, def);
            }
        }
    }
    for (key, def) in short {
        all.enums.entry(key).or_insert(def);
    }
    twice.sort();
    for name in twice {
        let message = format!("type '{name}' is defined differently twice; the first one is used");
        let params = [("kind", "type"), ("name", name.as_str())];
        problems.error("duplicate", &Place::document(document), &params, message);
    }
}
