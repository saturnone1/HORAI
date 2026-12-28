//! DDS sessions by topic: the documents, a domain and the topics to publish or subscribe.

use crate::{
    dds_schema::{self, EnumInfo, TypeInfo},
    env_profile, ProfileError,
};
use serde::{Deserialize, Serialize};
use sf_core::{Error, Result};
use sf_dds::{
    documents::{Catalog, Document, TopicRequest},
    qos::EndpointQos,
    rtps::TopicsConfig,
    DdsNetworkConfig, DEFAULT_MULTICAST_GROUP,
};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};

/// Optional environment-specific network settings for a DDS session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DdsNetworkSettings {
    /// NIC name (e.g. `eth0`, `en0`) or IPv4 address to bind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// External/NAT/Pod IPv4 address or hostname advertised to peers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advertised_address: Option<String>,
    /// Whether UDPv4 multicast discovery is enabled (`false` for Kubernetes / multicast-blocked nets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multicast_enabled: Option<bool>,
    /// Custom IPv4 multicast group (defaults to `239.255.0.1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multicast_group: Option<Ipv4Addr>,
    /// Explicit unicast discovery peers (`ip:port` or `hostname:port`, e.g. K8s Headless DNS).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unicast_peers: Vec<String>,
    /// Optional explicit discovery port (0 = ephemeral).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovery_port: Option<u16>,
    /// Optional explicit user data UDP port (0 or None = ephemeral).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_port: Option<u16>,
    /// Optional path/overlay MTU in bytes (576..=9000, e.g. `1450` for VXLAN/Geneve/OVS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<u16>,
}

impl DdsNetworkSettings {
    pub fn check(&self) -> std::result::Result<(), ProfileError> {
        if let Some(group) = self.multicast_group {
            if !group.is_multicast() {
                return Err(ProfileError {
                    field: "network.multicast_group",
                    message: format!("{group} is not an IPv4 multicast address"),
                });
            }
        }
        if let Some(mtu) = self.mtu {
            if !(env_profile::MIN_MTU..=env_profile::MAX_MTU).contains(&mtu) {
                return Err(ProfileError {
                    field: "network.mtu",
                    message: format!(
                        "mtu must be between {} and {}",
                        env_profile::MIN_MTU,
                        env_profile::MAX_MTU
                    ),
                });
            }
        }
        Ok(())
    }

    pub fn to_dds_config(&self, local_only: bool) -> Result<DdsNetworkConfig> {
        if local_only {
            return Ok(DdsNetworkConfig::loopback());
        }
        let bind_ip = match self
            .interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(iface) => env_profile::resolve_interface_ipv4(iface).ok_or_else(|| {
                Error::Config(format!(
                    "network interface '{iface}' could not be resolved to an IPv4 address"
                ))
            })?,
            None => Ipv4Addr::UNSPECIFIED,
        };
        let advertised_ip = match self
            .advertised_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(addr) => Some(resolve_ipv4_host(addr)?),
            None => None,
        };
        Ok(DdsNetworkConfig {
            bind_ip,
            advertised_ip,
            multicast_enabled: self.multicast_enabled.unwrap_or(true),
            multicast_group: self.multicast_group.unwrap_or(DEFAULT_MULTICAST_GROUP),
            unicast_peers: self.unicast_peers.clone(),
            local_only: false,
            discovery_port: self.discovery_port,
            data_port: self.data_port,
            mtu: self.mtu,
        })
    }
}

fn resolve_ipv4_host(host: &str) -> Result<Ipv4Addr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip);
    }
    (host, 0u16)
        .to_socket_addrs()
        .map_err(|e| Error::Config(format!("cannot resolve advertised_address '{host}': {e}")))?
        .find_map(|addr| match addr.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
        .ok_or_else(|| {
            Error::Config(format!(
                "advertised_address '{host}' did not resolve to an IPv4 address"
            ))
        })
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Publish,
    Subscribe,
    #[default]
    Both,
}

/// A QoS or topic document: DDS XML, IDL or ROS `.msg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentRef {
    /// File name; without `content` the name of a file on the server.
    pub name: String,
    /// Never reported back: it can be large.
    #[serde(default, skip_serializing)]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicChoice {
    pub topic: String,
    /// Needed when the documents define no such topic.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    #[serde(default)]
    pub direction: Direction,
    /// `Library::Profile` for both directions. Without it the QoS that the documents give the
    /// topic, else the default of DDS; an empty name always means the default of DDS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qos: Option<String>,
    /// Instead of `qos`, for one direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_qos: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe_qos: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicsProfile {
    pub documents: Vec<DocumentRef>,
    /// Without it the domain of the first topic, else 0.
    #[serde(default)]
    pub domain: Option<u16>,
    /// Use the loopback adapter only, so nothing leaves this computer.
    #[serde(default)]
    pub local_only: bool,
    /// Optional environment-specific network transport settings (NIC, advertised IP, unicast peers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<DdsNetworkSettings>,
    pub topics: Vec<TopicChoice>,
}

/// A topic of an open session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopicView {
    pub topic: String,
    #[serde(rename = "type")]
    pub type_name: String,
    /// QoS in use, for each direction that is.
    pub publish: Option<EndpointQos>,
    pub subscribe: Option<EndpointQos>,
}

/// What a client needs to publish on a session and to read its samples.
#[derive(Debug, Clone, Serialize)]
pub struct TopicsView {
    pub domain: u16,
    pub local_only: bool,
    pub topics: Vec<TopicView>,
    pub types: Vec<TypeInfo>,
    pub enums: Vec<EnumInfo>,
}

/// Reads documents by content or, without it, by the name of a file on the server.
pub fn read_documents(documents: &[DocumentRef]) -> Result<Vec<Document>> {
    documents
        .iter()
        .map(|document| {
            let content = match &document.content {
                Some(content) => content.clone(),
                None => dds_schema::read_file(&document.name)?,
            };
            Ok(Document {
                name: document.name.clone(),
                content,
            })
        })
        .collect()
}

impl TopicsProfile {
    pub fn check(&self) -> std::result::Result<(), ProfileError> {
        let error = |field, message: String| Err(ProfileError { field, message });
        if self.documents.is_empty() {
            return error("documents", "give at least a topic document".into());
        }
        if self.topics.is_empty() {
            return error("topics", "choose at least one topic".into());
        }
        if self.domain.is_some_and(|id| id > 232) {
            return error("domain", "a domain ID is 0 to 232".into());
        }
        for (i, choice) in self.topics.iter().enumerate() {
            if self.topics[..i].iter().any(|c| c.topic == choice.topic) {
                let message = format!("topic '{}' is given twice", choice.topic);
                return error("topics", message);
            }
        }
        if let Some(network) = &self.network {
            network.check()?;
        }
        Ok(())
    }

    /// The domain a session joins.
    fn domain(&self, catalog: &Catalog) -> u16 {
        self.domain.unwrap_or_else(|| {
            let first = self.topics.first().and_then(|t| catalog.topic(&t.topic, 0));
            let domain = first.and_then(|topic| topic.domain.as_ref());
            let known = catalog.domains.iter().find(|d| Some(&d.name) == domain);
            known.map_or(0, |d| d.id)
        })
    }

    pub(crate) fn prepare(self) -> Result<(TopicsConfig, TopicsView)> {
        let catalog = Catalog::read(&read_documents(&self.documents)?);
        if let Some(broken) = catalog.documents.iter().find(|d| !d.readable) {
            let why = catalog.problems.iter().find(|p| p.document == broken.name);
            return Err(Error::Config(format!(
                "document '{}' cannot be read: {}",
                broken.name,
                why.map_or("unknown reason", |p| p.message.as_str())
            )));
        }
        let domain = self.domain(&catalog);
        let mut plans = Vec::new();
        for choice in self.topics {
            plans.push(catalog.plan(
                domain,
                &TopicRequest {
                    publish: choice.direction != Direction::Subscribe,
                    subscribe: choice.direction != Direction::Publish,
                    publish_profile: choice.publish_qos.or_else(|| choice.qos.clone()),
                    subscribe_profile: choice.subscribe_qos.or(choice.qos),
                    topic: choice.topic,
                    type_name: choice.type_name,
                },
            )?);
        }
        let (types, enums) = dds_schema::types(&catalog.schema);
        let view = TopicsView {
            domain,
            local_only: self.local_only,
            topics: plans
                .iter()
                .map(|plan| TopicView {
                    topic: plan.topic.clone(),
                    type_name: plan.type_name.clone(),
                    publish: plan.publish.clone(),
                    subscribe: plan.subscribe.clone(),
                })
                .collect(),
            types,
            enums,
        };
        let network = self
            .network
            .as_ref()
            .map(|n| n.to_dds_config(self.local_only))
            .transpose()?;
        let config = TopicsConfig {
            schema: catalog.schema,
            domain,
            local_only: self.local_only,
            network,
            topics: plans,
        };
        Ok((config, view))
    }
}
