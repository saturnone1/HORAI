//! The QoS of one data writer or data reader, with the defaults of the DDS specification.
//!
//! Only policies that take effect with the built-in RTPS implementation are here. Others are
//! reported when a document sets them.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::documents::{Problems, Severity};
use crate::xml_schema::{child_text, children, DurabilityKind, HistoryKind, ReliabilityKind};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointQos {
    #[serde(serialize_with = "reliability")]
    pub reliability: ReliabilityKind,
    #[serde(serialize_with = "durability")]
    pub durability: DurabilityKind,
    /// Samples kept; `null` keeps all.
    #[serde(rename = "history_depth", serialize_with = "history")]
    pub history: HistoryKind,
    /// `null` is infinite, here and below.
    pub deadline_ns: Option<u64>,
    /// Only for a writer.
    pub lifespan_ns: Option<u64>,
    /// Only for a reader; 0 passes everything.
    pub minimum_separation_ns: u64,
    pub exclusive_ownership: bool,
    /// Only for a writer.
    pub ownership_strength: i32,
    pub by_source_timestamp: bool,
    /// `null` is unlimited, here and below.
    pub max_samples: Option<u32>,
    pub max_instances: Option<u32>,
    pub max_samples_per_instance: Option<u32>,
    pub partitions: Vec<String>,
    /// Policies that a document sets; the others have the default of the specification.
    pub from_document: BTreeSet<&'static str>,
}

fn reliability<S: serde::Serializer>(kind: &ReliabilityKind, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(match kind {
        ReliabilityKind::BestEffort => "best_effort",
        ReliabilityKind::Reliable => "reliable",
    })
}

fn durability<S: serde::Serializer>(kind: &DurabilityKind, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(match kind {
        DurabilityKind::Volatile => "volatile",
        DurabilityKind::TransientLocal => "transient_local",
        DurabilityKind::Transient => "transient",
        DurabilityKind::Persistent => "persistent",
    })
}

fn history<S: serde::Serializer>(kind: &HistoryKind, s: S) -> Result<S::Ok, S::Error> {
    match kind {
        HistoryKind::KeepLast(depth) => s.serialize_some(depth),
        HistoryKind::KeepAll => s.serialize_none(),
    }
}

/// Where something is in a document.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub document: &'a str,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl<'a> Place<'a> {
    pub fn document(document: &'a str) -> Self {
        Self {
            document,
            line: None,
            column: None,
        }
    }

    pub fn of(document: &'a str, node: roxmltree::Node<'_, '_>) -> Self {
        let position = node.document().text_pos_at(node.range().start);
        Self {
            document,
            line: Some(position.row),
            column: Some(position.col),
        }
    }
}

/// A duration, or `None` for an infinite one.
type Period = Option<u64>;

fn period(node: roxmltree::Node<'_, '_>) -> Result<Period, String> {
    let mut nanos = 0u64;
    for (tag, unit) in [("sec", 1_000_000_000), ("nanosec", 1)] {
        let Some(text) = child_text(node, tag) else {
            continue;
        };
        if text.contains("INFINIT") {
            return Ok(None);
        }
        let value: u64 = text.parse().map_err(|_| text.clone())?;
        nanos = nanos.saturating_add(value.saturating_mul(unit));
    }
    // 0x7fffffff seconds is how DDS writes "infinite" as a number.
    Ok(Some(nanos).filter(|n| *n < 0x7fff_ffff * 1_000_000_000))
}

fn limit(text: &str) -> Result<Option<u32>, String> {
    if text.contains("UNLIMITED") || text == "-1" {
        return Ok(None);
    }
    let value = text.parse().ok().filter(|n| *n > 0);
    value.map(Some).ok_or_else(|| text.to_owned())
}

fn choose<T: Copy>(text: &str, known: &[(&str, T)]) -> Result<T, String> {
    let short = text.trim();
    known
        .iter()
        .find(|(name, _)| short == *name || short.starts_with(&format!("{name}_")))
        .map(|(_, value)| *value)
        .ok_or_else(|| text.to_owned())
}

impl EndpointQos {
    /// The specification has reliable writers and best-effort readers.
    pub fn default_for(publish: bool) -> Self {
        Self {
            reliability: if publish {
                ReliabilityKind::Reliable
            } else {
                ReliabilityKind::BestEffort
            },
            durability: DurabilityKind::Volatile,
            history: HistoryKind::KeepLast(1),
            deadline_ns: None,
            lifespan_ns: None,
            minimum_separation_ns: 0,
            exclusive_ownership: false,
            ownership_strength: 0,
            by_source_timestamp: false,
            max_samples: None,
            max_instances: None,
            max_samples_per_instance: None,
            partitions: Vec::new(),
            from_document: BTreeSet::new(),
        }
    }

    /// Takes over what a `<datawriter_qos>`, `<publisher_qos>` or similar element sets.
    pub(crate) fn apply(
        &mut self,
        element: roxmltree::Node<'_, '_>,
        document: &str,
        problems: &mut Problems,
    ) {
        for policy in element.children().filter(roxmltree::Node::is_element) {
            let place = Place::of(document, policy);
            let tag = policy.tag_name().name();
            match self.apply_policy(policy, tag) {
                Ok(Some(name)) => {
                    self.from_document.insert(name);
                    if name == "durability"
                        && matches!(
                            self.durability,
                            DurabilityKind::Transient | DurabilityKind::Persistent
                        )
                    {
                        let message =
                            "samples are kept in memory while the writer runs, not longer";
                        problems.add(
                            Severity::Warning,
                            "durability_in_memory",
                            &place,
                            &[],
                            message.to_owned(),
                        );
                    }
                }
                Ok(None) => {
                    let message = format!("the QoS policy '{tag}' has no effect here");
                    let params = [("policy", tag)];
                    problems.add(
                        Severity::Warning,
                        "policy_not_supported",
                        &place,
                        &params,
                        message,
                    );
                }
                Err(value) => {
                    let message = format!("'{value}' is not a value for the QoS policy '{tag}'");
                    let params = [("policy", tag), ("value", value.as_str())];
                    problems.add(
                        Severity::Error,
                        "invalid_qos_value",
                        &place,
                        &params,
                        message,
                    );
                }
            }
        }
    }

    /// The name of the policy, `None` if it is not supported, or the value that is wrong.
    fn apply_policy(
        &mut self,
        node: roxmltree::Node<'_, '_>,
        tag: &str,
    ) -> Result<Option<&'static str>, String> {
        let kind = child_text(node, "kind");
        let duration = |name| children(node, name).next().map(period).transpose();
        Ok(Some(match tag {
            "reliability" => {
                if let Some(kind) = kind {
                    let known = [
                        ("BEST_EFFORT", ReliabilityKind::BestEffort),
                        ("RELIABLE", ReliabilityKind::Reliable),
                    ];
                    self.reliability = choose(&kind, &known)?;
                }
                "reliability"
            }
            "durability" => {
                if let Some(kind) = kind {
                    let known = [
                        ("VOLATILE", DurabilityKind::Volatile),
                        ("TRANSIENT_LOCAL", DurabilityKind::TransientLocal),
                        ("TRANSIENT", DurabilityKind::Transient),
                        ("PERSISTENT", DurabilityKind::Persistent),
                    ];
                    self.durability = choose(&kind, &known)?;
                }
                "durability"
            }
            "history" => {
                let before = match self.history {
                    HistoryKind::KeepLast(depth) => depth,
                    HistoryKind::KeepAll => 1,
                };
                let depth = match child_text(node, "depth") {
                    Some(text) => text.parse().ok().filter(|d| *d > 0).ok_or(text)?,
                    None => before,
                };
                let keep_all = match kind {
                    Some(kind) => choose(&kind, &[("KEEP_LAST", false), ("KEEP_ALL", true)])?,
                    None => self.history == HistoryKind::KeepAll,
                };
                self.history = if keep_all {
                    HistoryKind::KeepAll
                } else {
                    HistoryKind::KeepLast(depth)
                };
                "history"
            }
            "deadline" => {
                if let Some(period) = duration("period")? {
                    if period == Some(0) {
                        return Err("0".into());
                    }
                    self.deadline_ns = period;
                }
                "deadline"
            }
            "lifespan" => {
                if let Some(period) = duration("duration")? {
                    self.lifespan_ns = period;
                }
                "lifespan"
            }
            "time_based_filter" => {
                if let Some(period) = duration("minimum_separation")? {
                    self.minimum_separation_ns = period.unwrap_or(u64::MAX);
                }
                "time_based_filter"
            }
            "ownership" => {
                if let Some(kind) = kind {
                    self.exclusive_ownership =
                        choose(&kind, &[("SHARED", false), ("EXCLUSIVE", true)])?;
                }
                "ownership"
            }
            "ownership_strength" => {
                if let Some(text) = child_text(node, "value") {
                    self.ownership_strength = text.parse().map_err(|_| text)?;
                }
                "ownership_strength"
            }
            "destination_order" => {
                if let Some(kind) = kind {
                    let known = [
                        ("BY_RECEPTION_TIMESTAMP", false),
                        ("BY_SOURCE_TIMESTAMP", true),
                    ];
                    self.by_source_timestamp = choose(&kind, &known)?;
                }
                "destination_order"
            }
            "resource_limits" => {
                for (name, place) in [
                    ("max_samples", &mut self.max_samples),
                    ("max_instances", &mut self.max_instances),
                    (
                        "max_samples_per_instance",
                        &mut self.max_samples_per_instance,
                    ),
                ] {
                    if let Some(text) = child_text(node, name) {
                        *place = limit(&text)?;
                    }
                }
                "resource_limits"
            }
            "partition" => {
                self.partitions = children(node, "name")
                    .flat_map(|name| children(name, "element"))
                    .filter_map(|e| e.text().map(|t| t.trim().to_owned()))
                    .filter(|name| !name.is_empty())
                    .collect();
                "partition"
            }
            _ => return Ok(None),
        }))
    }

    /// Values that contradict each other, for which no writer or reader can be created.
    pub fn contradiction(&self) -> Option<&'static str> {
        let depth = match self.history {
            HistoryKind::KeepLast(depth) => u32::try_from(depth).unwrap_or(1),
            HistoryKind::KeepAll => 1,
        };
        if depth > self.max_samples_per_instance.unwrap_or(u32::MAX) {
            Some("history depth is larger than max_samples_per_instance")
        } else if depth > self.max_samples.unwrap_or(u32::MAX) {
            Some("history depth is larger than max_samples")
        } else if self.max_samples_per_instance.unwrap_or(1) > self.max_samples.unwrap_or(u32::MAX)
        {
            Some("max_samples_per_instance is larger than max_samples")
        } else if self.minimum_separation_ns > self.deadline_ns.unwrap_or(u64::MAX) {
            Some("minimum_separation is longer than the deadline")
        } else {
            None
        }
    }

    pub(crate) fn check(&self, place: &Place<'_>, problems: &mut Problems) {
        if let Some(why) = self.contradiction() {
            let params = [("detail", why)];
            problems.add(
                Severity::Error,
                "contradicting_qos",
                place,
                &params,
                why.to_owned(),
            );
        }
    }
}
