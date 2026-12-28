//! Multi-environment connection mode & network profile configuration.
//!
//! Supports Linux, Windows, macOS, Docker (bridge/host), and Kubernetes (Pod/Service/Headless DNS)
//! with JSON persistence, built-in presets, validation, and `HORAI_*` environment variable overrides.

use crate::packet;
use serde::{Deserialize, Serialize};
use sf_core::{Error, Result};
use std::{
    collections::BTreeMap,
    env,
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

/// Runtime or target platform environment.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetEnvironment {
    #[default]
    Linux,
    Windows,
    Macos,
    Docker,
    Kubernetes,
}

impl TargetEnvironment {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "linux" => Some(Self::Linux),
            "windows" | "win" => Some(Self::Windows),
            "macos" | "darwin" | "osx" => Some(Self::Macos),
            "docker" | "container" => Some(Self::Docker),
            "kubernetes" | "k8s" => Some(Self::Kubernetes),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
            Self::Macos => "macOS",
            Self::Docker => "Docker",
            Self::Kubernetes => "Kubernetes",
        }
    }
}

/// High-level HORAI connection mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionMode {
    /// Loopback-only local testing on this machine.
    #[default]
    Local,
    /// Direct LAN / multi-host communication over a chosen network adapter.
    Lan,
    /// Docker container runtime (bridge or host networking).
    Docker,
    /// Kubernetes cluster (Pod IP, Service / Headless DNS, unicast discovery).
    Kubernetes,
    /// Operator-customized network parameters.
    Custom,
}

impl ConnectionMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local" | "loopback" => Some(Self::Local),
            "lan" | "network" | "direct" => Some(Self::Lan),
            "docker" | "container" => Some(Self::Docker),
            "kubernetes" | "k8s" => Some(Self::Kubernetes),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Default transport selected when applying a profile.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultTransport {
    #[default]
    Tcp,
    Udp,
    Dds,
}

impl DefaultTransport {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "tcp" => Some(Self::Tcp),
            "udp" => Some(Self::Udp),
            "dds" => Some(Self::Dds),
            _ => None,
        }
    }
}

/// How DDS discovery operates in the target environment.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DdsDiscoveryMode {
    /// Use multicast when enabled, otherwise unicast peers.
    #[default]
    Auto,
    /// Loopback-only participant (nothing leaves this host).
    LocalOnly,
    /// Standard RTPS UDPv4 multicast discovery.
    Multicast,
    /// Unicast-only initial peer discovery (required when multicast is unavailable, e.g. K8s).
    Unicast,
}

impl DdsDiscoveryMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "local_only" | "local" | "loopback" => Some(Self::LocalOnly),
            "multicast" => Some(Self::Multicast),
            "unicast" => Some(Self::Unicast),
            _ => None,
        }
    }
}

/// Minimum supported IPv4 path/overlay MTU in bytes (RFC 791).
pub const MIN_MTU: u16 = 576;
/// Maximum configurable network MTU in bytes (jumbo frames).
pub const MAX_MTU: u16 = 9000;
/// Standard Ethernet MTU in bytes.
pub const DEFAULT_MTU: u16 = 1500;
/// IPv4 (20 B) + UDP (8 B) header overhead.
pub const IPV4_UDP_OVERHEAD: u16 = 28;

/// Docker container networking mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockerNetworkMode {
    #[default]
    Bridge,
    Host,
    /// Open vSwitch / private L2 bridge (supports multicast & overlay MTU).
    Ovs,
    /// Docker Macvlan L2 bridge (direct L2 / multicast on secondary NIC).
    Macvlan,
}

impl DockerNetworkMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "bridge" => Some(Self::Bridge),
            "host" => Some(Self::Host),
            "ovs" | "ovs-bridge" | "open-vswitch" | "private-bridge" => Some(Self::Ovs),
            "macvlan" | "ipvlan" => Some(Self::Macvlan),
            _ => None,
        }
    }

    /// Returns true when the Docker network mode provides L2 multicast connectivity.
    pub fn supports_l2_multicast(self) -> bool {
        matches!(self, Self::Host | Self::Ovs | Self::Macvlan)
    }
}

/// Environment-specific network configuration shared across TCP, UDP, and DDS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkProfile {
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
    /// Network interface name (e.g. `eth0`, `net1`, `en0`) or IPv4 address for data traffic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// External IP or hostname advertised to peers (Docker bridge/NAT, K8s Pod IP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advertised_address: Option<String>,
    /// Whether UDP/RTPS multicast is available and enabled in this environment.
    pub multicast_enabled: bool,
    /// IPv4 multicast group address (e.g. `239.255.0.1` for DDS or `239.255.77.1` for UDP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multicast_group: Option<String>,
    /// Explicit unicast peer endpoints (`host:port` or K8s Headless DNS `pod.svc:port`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unicast_peers: Vec<String>,
    /// DDS domain ID (0..=232).
    pub dds_domain: u16,
    pub dds_discovery: DdsDiscoveryMode,
    /// Optional fixed UDP port for DDS user data (useful in Docker bridge / Kubernetes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dds_data_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_network_mode: Option<DockerNetworkMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub k8s_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub k8s_service_dns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub k8s_pod_ip: Option<String>,
    /// Kubernetes Multus NetworkAttachmentDefinition name (e.g. `horai-ovs-data` or `ns/ovs-net`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub k8s_multus_network: Option<String>,
    /// Optional path/overlay MTU in bytes (576..=9000, e.g. `1450` for VXLAN/Geneve/OVS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<u16>,
}

impl Default for NetworkProfile {
    fn default() -> Self {
        Self {
            bind_host: "127.0.0.1".into(),
            bind_port: 0,
            target_host: "127.0.0.1".into(),
            target_port: 9000,
            interface: Some("127.0.0.1".into()),
            advertised_address: None,
            multicast_enabled: true,
            multicast_group: Some("239.255.0.1".into()),
            unicast_peers: Vec::new(),
            dds_domain: 0,
            dds_discovery: DdsDiscoveryMode::LocalOnly,
            dds_data_port: None,
            docker_network_mode: None,
            k8s_namespace: None,
            k8s_service_dns: None,
            k8s_pod_ip: None,
            k8s_multus_network: None,
            mtu: None,
        }
    }
}

impl NetworkProfile {
    /// Resolves the data-plane IPv4 address from `interface` (e.g. `net1` / `eth1` / IPv4),
    /// separated from the management/Web UI bind address.
    pub fn resolve_data_ipv4_from(&self, interfaces: &[packet::NetInterface]) -> Option<Ipv4Addr> {
        if let Some(iface) = self
            .interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(ip) = resolve_interface_ipv4_from(iface, interfaces) {
                if !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
        if let Ok(ip) = self.bind_host.trim().parse::<Ipv4Addr>() {
            if !ip.is_unspecified() {
                return Some(ip);
            }
        }
        None
    }

    /// Resolves the data-plane IPv4 address against the live host interfaces.
    pub fn resolve_data_ipv4(&self) -> Option<Ipv4Addr> {
        self.resolve_data_ipv4_from(&packet::list_interfaces())
    }

    /// Computes the data-plane `ip:port` bind string for TCP/UDP traffic, preferring the
    /// selected data interface IPv4 over wildcard/management bind hosts.
    pub fn resolve_data_bind_addr_from(
        &self,
        port: u16,
        interfaces: &[packet::NetInterface],
    ) -> String {
        if let Some(ip) = self.resolve_data_ipv4_from(interfaces) {
            format!("{ip}:{port}")
        } else {
            format!("{}:{port}", self.bind_host.trim())
        }
    }

    /// Resolves the DDS RTPS advertised IPv4 address in priority order:
    /// 1) Explicit `advertised_address` (if IPv4)
    /// 2) Selected data interface IPv4 (e.g. `net1` on OVS/Multus)
    /// 3) First non-loopback IPv4 adapter fallback
    pub fn resolve_advertised_ipv4_from(
        &self,
        interfaces: &[packet::NetInterface],
    ) -> Option<Ipv4Addr> {
        if let Some(adv) = self
            .advertised_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(ip) = adv.parse::<Ipv4Addr>() {
                if !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
        if let Some(iface) = self
            .interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(ip) = resolve_interface_ipv4_from(iface, interfaces) {
                if !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
        interfaces
            .iter()
            .filter(|i| !i.is_ipv6 && !i.is_loopback)
            .find_map(|i| i.ip.parse::<Ipv4Addr>().ok())
            .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
    }

    /// Resolves the OS-reported MTU of the selected interface, if available.
    pub fn detected_mtu_from(&self, interfaces: &[packet::NetInterface]) -> Option<u32> {
        let iface = self
            .interface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        resolve_interface_mtu_from(iface, interfaces)
    }

    /// Returns the effective MTU in bytes: explicit `mtu` -> detected interface MTU (clamped to
    /// `MIN_MTU..=MAX_MTU`) -> standard `1500`.
    pub fn effective_mtu_from(&self, interfaces: &[packet::NetInterface]) -> u16 {
        if let Some(mtu) = self.mtu {
            return mtu;
        }
        if let Some(detected) = self.detected_mtu_from(interfaces) {
            if let Ok(mtu) = u16::try_from(detected) {
                if (MIN_MTU..=MAX_MTU).contains(&mtu) {
                    return mtu;
                }
            }
        }
        DEFAULT_MTU
    }

    /// Maximum UDP payload size in bytes that avoids IPv4 fragmentation at the effective MTU.
    pub fn safe_udp_payload_from(&self, interfaces: &[packet::NetInterface]) -> u16 {
        self.effective_mtu_from(interfaces)
            .saturating_sub(IPV4_UDP_OVERHEAD)
    }
}

/// Complete HORAI connection mode and environment profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvironmentProfile {
    pub mode: ConnectionMode,
    pub environment: TargetEnvironment,
    pub transport: DefaultTransport,
    pub network: NetworkProfile,
}

impl Default for EnvironmentProfile {
    fn default() -> Self {
        Self::for_environment(detect_environment(), ConnectionMode::Local)
    }
}

/// Validation error with a field path for API / UI highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub field: &'static str,
    pub message: String,
}

/// Built-in preset template returned to the UI and CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentPreset {
    pub id: String,
    pub label: String,
    pub profile: EnvironmentProfile,
}

/// Effective environment state returned by `/api/v1/environment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentState {
    /// Whether the operator has explicitly saved a profile or configured it via `HORAI_*`.
    pub configured: bool,
    pub detected_os: TargetEnvironment,
    pub detected_env: TargetEnvironment,
    pub profile: EnvironmentProfile,
    /// Names of `HORAI_*` environment variables currently overriding fields.
    pub env_overrides: Vec<String>,
    /// Canonical profile field paths locked by active `HORAI_*` / `POD_*` environment overrides.
    #[serde(default)]
    pub locked_fields: Vec<String>,
    /// Requested fields that were ignored/overridden by active `HORAI_*` locks during a write.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_locked_fields: Vec<String>,
    /// IPv4 address resolved from `profile.network.interface` (when bound to a specific data NIC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_interface_ip: Option<String>,
    /// OS-reported MTU of the selected interface, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_mtu: Option<u32>,
    /// Effective MTU in bytes (explicit `mtu` -> detected interface MTU -> 1500).
    #[serde(default = "default_mtu")]
    pub effective_mtu: u16,
    /// Safe IPv4 UDP payload limit in bytes (`effective_mtu - 28`) to avoid fragmentation.
    #[serde(default = "default_safe_udp_payload")]
    pub safe_udp_payload: u16,
    pub presets: Vec<EnvironmentPreset>,
}

fn default_mtu() -> u16 {
    DEFAULT_MTU
}

fn default_safe_udp_payload() -> u16 {
    DEFAULT_MTU - IPV4_UDP_OVERHEAD
}

/// Compact summary embedded in `/api/v1/status` and `/healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentSummary {
    pub configured: bool,
    pub mode: ConnectionMode,
    pub environment: TargetEnvironment,
    pub detected_env: TargetEnvironment,
    pub transport: DefaultTransport,
    pub bind: String,
    pub target: String,
    pub dds_discovery: DdsDiscoveryMode,
    pub multicast_enabled: bool,
}

impl EnvironmentProfile {
    /// Builds a recommended default profile for an environment and connection mode.
    pub fn for_environment(environment: TargetEnvironment, mode: ConnectionMode) -> Self {
        let mut network = NetworkProfile::default();
        match (environment, mode) {
            (TargetEnvironment::Docker, _) | (_, ConnectionMode::Docker) => {
                network.bind_host = "0.0.0.0".into();
                network.bind_port = 9000;
                network.target_host = "host.docker.internal".into();
                network.target_port = 9000;
                network.interface = Some("0.0.0.0".into());
                network.advertised_address = Some("127.0.0.1".into());
                network.multicast_enabled = false;
                network.multicast_group = Some("239.255.0.1".into());
                network.unicast_peers = vec!["host.docker.internal:7400".into()];
                network.dds_discovery = DdsDiscoveryMode::Unicast;
                network.dds_data_port = Some(7401);
                network.docker_network_mode = Some(DockerNetworkMode::Bridge);
                Self {
                    mode: ConnectionMode::Docker,
                    environment: TargetEnvironment::Docker,
                    transport: DefaultTransport::Tcp,
                    network,
                }
            }
            (TargetEnvironment::Kubernetes, _) | (_, ConnectionMode::Kubernetes) => {
                let ns = env_nonempty("HORAI_K8S_NAMESPACE")
                    .or_else(|| env_nonempty("POD_NAMESPACE"))
                    .unwrap_or_else(|| "default".into());
                let svc_dns = env_nonempty("HORAI_K8S_SERVICE_DNS")
                    .unwrap_or_else(|| format!("horai-headless.{ns}.svc.cluster.local"));
                let pod_ip = env_nonempty("HORAI_K8S_POD_IP").or_else(|| env_nonempty("POD_IP"));
                let multus = env_nonempty("HORAI_K8S_MULTUS_NETWORK");
                network.bind_host = "0.0.0.0".into();
                network.bind_port = 9000;
                network.target_host = svc_dns.clone();
                network.target_port = 9000;
                if multus.is_some() {
                    network.interface = Some("net1".into());
                    network.advertised_address = None;
                    network.multicast_enabled = true;
                    network.multicast_group = Some("239.255.0.1".into());
                    network.dds_discovery = DdsDiscoveryMode::Multicast;
                } else {
                    network.interface = pod_ip.clone().or_else(|| Some("0.0.0.0".into()));
                    network.advertised_address = pod_ip.clone();
                    network.multicast_enabled = false;
                    network.multicast_group = None;
                    network.dds_discovery = DdsDiscoveryMode::Unicast;
                }
                network.unicast_peers = vec![format!("{svc_dns}:7400")];
                network.dds_data_port = Some(7401);
                network.k8s_namespace = Some(ns);
                network.k8s_service_dns = Some(svc_dns);
                network.k8s_pod_ip = pod_ip;
                network.k8s_multus_network = multus;
                Self {
                    mode: ConnectionMode::Kubernetes,
                    environment: TargetEnvironment::Kubernetes,
                    transport: DefaultTransport::Dds,
                    network,
                }
            }
            (env, ConnectionMode::Lan) => {
                network.bind_host = "0.0.0.0".into();
                network.bind_port = 9000;
                network.target_host = "127.0.0.1".into();
                network.target_port = 9000;
                network.interface = Some("0.0.0.0".into());
                network.multicast_enabled = true;
                network.multicast_group = Some("239.255.0.1".into());
                network.dds_discovery = DdsDiscoveryMode::Multicast;
                Self {
                    mode: ConnectionMode::Lan,
                    environment: env,
                    transport: DefaultTransport::Tcp,
                    network,
                }
            }
            (env, other_mode) => {
                network.bind_host = "127.0.0.1".into();
                network.bind_port = 0;
                network.target_host = "127.0.0.1".into();
                network.target_port = 9000;
                network.interface = Some("127.0.0.1".into());
                network.multicast_enabled = true;
                network.multicast_group = Some("239.255.0.1".into());
                network.dds_discovery = DdsDiscoveryMode::LocalOnly;
                Self {
                    mode: other_mode,
                    environment: env,
                    transport: DefaultTransport::Tcp,
                    network,
                }
            }
        }
    }

    /// Validates all fields and cross-field constraints.
    pub fn validate(&self) -> std::result::Result<(), ValidationError> {
        let err = |field, message: String| Err(ValidationError { field, message });

        let bind_host = self.network.bind_host.trim();
        if bind_host.is_empty() || bind_host.contains(char::is_whitespace) {
            return err(
                "network.bind_host",
                "bind_host must be a non-empty IP address or hostname".into(),
            );
        }

        let target_host = self.network.target_host.trim();
        if target_host.is_empty() || target_host.contains(char::is_whitespace) {
            return err(
                "network.target_host",
                "target_host must be a non-empty IP address or hostname".into(),
            );
        }

        if self.network.target_port == 0 {
            return err(
                "network.target_port",
                "target_port must be between 1 and 65535".into(),
            );
        }

        if self.network.dds_domain > 232 {
            return err(
                "network.dds_domain",
                "dds_domain must be between 0 and 232".into(),
            );
        }

        if let Some(group) = self
            .network
            .multicast_group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match group.parse::<Ipv4Addr>() {
                Ok(ip) if ip.is_multicast() => {}
                _ => {
                    return err(
                        "network.multicast_group",
                        format!("'{group}' is not a valid IPv4 multicast address (224.0.0.0/4)"),
                    );
                }
            }
        }

        if let Some(adv) = self
            .network
            .advertised_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if adv.contains(char::is_whitespace) {
                return err(
                    "network.advertised_address",
                    "advertised_address cannot contain whitespace".into(),
                );
            }
        }

        for peer in &self.network.unicast_peers {
            let trimmed = peer.trim();
            if !is_valid_host_port(trimmed) {
                return err(
                    "network.unicast_peers",
                    format!("invalid unicast peer '{peer}': expected host:port"),
                );
            }
        }

        if self.network.dds_discovery == DdsDiscoveryMode::Multicast
            && !self.network.multicast_enabled
        {
            return err(
                "network.dds_discovery",
                "multicast DDS discovery requires multicast_enabled = true".into(),
            );
        }

        if let Some(pod_ip) = self
            .network
            .k8s_pod_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if pod_ip.parse::<IpAddr>().is_err() {
                return err(
                    "network.k8s_pod_ip",
                    format!("'{pod_ip}' is not a valid IP address"),
                );
            }
        }

        if let Some(multus) = self
            .network
            .k8s_multus_network
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if multus.contains(char::is_whitespace) {
                return err(
                    "network.k8s_multus_network",
                    "k8s_multus_network cannot contain whitespace".into(),
                );
            }
        }

        if let Some(mtu) = self.network.mtu {
            if !(MIN_MTU..=MAX_MTU).contains(&mtu) {
                return err(
                    "network.mtu",
                    format!("mtu must be between {MIN_MTU} and {MAX_MTU}"),
                );
            }
        }

        Ok(())
    }

    /// Normalizes whitespace and trims empty optional strings.
    pub fn normalize(&mut self) {
        self.network.bind_host = self.network.bind_host.trim().to_owned();
        self.network.target_host = self.network.target_host.trim().to_owned();
        let clean_opt = |opt: &mut Option<String>| {
            *opt = opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        };
        clean_opt(&mut self.network.interface);
        clean_opt(&mut self.network.advertised_address);
        clean_opt(&mut self.network.multicast_group);
        clean_opt(&mut self.network.k8s_namespace);
        clean_opt(&mut self.network.k8s_service_dns);
        clean_opt(&mut self.network.k8s_pod_ip);
        clean_opt(&mut self.network.k8s_multus_network);
        self.network.unicast_peers = self
            .network
            .unicast_peers
            .iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
    }

    /// Applies `HORAI_*` environment variable overrides and returns the names of applied vars.
    pub fn apply_env_overrides(&mut self) -> Vec<String> {
        let vars: BTreeMap<String, String> = env::vars().collect();
        self.apply_overrides_from(&vars)
    }

    /// Testable override application from an explicit map of variables.
    pub fn apply_overrides_from(&mut self, vars: &BTreeMap<String, String>) -> Vec<String> {
        let mut applied = Vec::new();
        let get = |key: &str| {
            vars.get(key)
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };

        if let Some(v) = get("HORAI_ENV").and_then(|v| TargetEnvironment::parse(&v)) {
            self.environment = v;
            applied.push("HORAI_ENV".into());
        }
        if let Some(v) = get("HORAI_CONNECTION_MODE").and_then(|v| ConnectionMode::parse(&v)) {
            self.mode = v;
            applied.push("HORAI_CONNECTION_MODE".into());
        }
        if let Some(v) = get("HORAI_TRANSPORT").and_then(|v| DefaultTransport::parse(&v)) {
            self.transport = v;
            applied.push("HORAI_TRANSPORT".into());
        }
        if let Some(v) = get("HORAI_BIND_HOST") {
            self.network.bind_host = v;
            applied.push("HORAI_BIND_HOST".into());
        }
        if let Some(v) = get("HORAI_BIND_PORT").and_then(|v| v.parse::<u16>().ok()) {
            self.network.bind_port = v;
            applied.push("HORAI_BIND_PORT".into());
        }
        if let Some(v) = get("HORAI_TARGET_HOST") {
            self.network.target_host = v;
            applied.push("HORAI_TARGET_HOST".into());
        }
        if let Some(v) = get("HORAI_TARGET_PORT").and_then(|v| v.parse::<u16>().ok()) {
            self.network.target_port = v;
            applied.push("HORAI_TARGET_PORT".into());
        }
        if let Some(v) = get("HORAI_INTERFACE") {
            self.network.interface = Some(v);
            applied.push("HORAI_INTERFACE".into());
        }
        if let Some(v) = get("HORAI_ADVERTISED_ADDR") {
            self.network.advertised_address = Some(v);
            applied.push("HORAI_ADVERTISED_ADDR".into());
        }
        if let Some(v) = get("HORAI_MULTICAST_ENABLED").and_then(|v| parse_bool(&v)) {
            self.network.multicast_enabled = v;
            applied.push("HORAI_MULTICAST_ENABLED".into());
        }
        if let Some(v) = get("HORAI_MULTICAST_GROUP") {
            self.network.multicast_group = Some(v);
            applied.push("HORAI_MULTICAST_GROUP".into());
        }
        if let Some(v) = get("HORAI_UNICAST_PEERS") {
            self.network.unicast_peers = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            applied.push("HORAI_UNICAST_PEERS".into());
        }
        if let Some(v) = get("HORAI_DDS_DOMAIN")
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|d| *d <= 232)
        {
            self.network.dds_domain = v;
            applied.push("HORAI_DDS_DOMAIN".into());
        }
        if let Some(v) = get("HORAI_DDS_DISCOVERY").and_then(|v| DdsDiscoveryMode::parse(&v)) {
            self.network.dds_discovery = v;
            applied.push("HORAI_DDS_DISCOVERY".into());
        }
        if let Some(v) = get("HORAI_DDS_DATA_PORT").and_then(|v| v.parse::<u16>().ok()) {
            self.network.dds_data_port = (v > 0).then_some(v);
            applied.push("HORAI_DDS_DATA_PORT".into());
        }
        if let Some(v) = get("HORAI_DOCKER_NETWORK").and_then(|v| DockerNetworkMode::parse(&v)) {
            self.network.docker_network_mode = Some(v);
            if v.supports_l2_multicast() && !applied.iter().any(|k| k == "HORAI_MULTICAST_ENABLED")
            {
                self.network.multicast_enabled = true;
                if !applied.iter().any(|k| k == "HORAI_DDS_DISCOVERY") {
                    self.network.dds_discovery = DdsDiscoveryMode::Multicast;
                }
            }
            applied.push("HORAI_DOCKER_NETWORK".into());
        }
        if let Some(v) = get("HORAI_K8S_NAMESPACE").or_else(|| get("POD_NAMESPACE")) {
            let key = if vars.contains_key("HORAI_K8S_NAMESPACE") {
                "HORAI_K8S_NAMESPACE"
            } else {
                "POD_NAMESPACE"
            };
            self.network.k8s_namespace = Some(v);
            applied.push(key.into());
        }
        if let Some(v) = get("HORAI_K8S_SERVICE_DNS") {
            self.network.k8s_service_dns = Some(v);
            applied.push("HORAI_K8S_SERVICE_DNS".into());
        }
        if let Some(v) = get("HORAI_K8S_MULTUS_NETWORK") {
            self.network.k8s_multus_network = Some(v);
            if !applied.iter().any(|k| k == "HORAI_INTERFACE") {
                let current_is_default = self
                    .network
                    .interface
                    .as_deref()
                    .map_or(true, |i| i.is_empty() || i == "0.0.0.0" || i == "127.0.0.1");
                if current_is_default {
                    self.network.interface = Some("net1".into());
                }
            }
            if !applied.iter().any(|k| k == "HORAI_MULTICAST_ENABLED") {
                self.network.multicast_enabled = true;
            }
            if !applied.iter().any(|k| k == "HORAI_DDS_DISCOVERY") && self.network.multicast_enabled
            {
                self.network.dds_discovery = DdsDiscoveryMode::Multicast;
            }
            applied.push("HORAI_K8S_MULTUS_NETWORK".into());
        }
        if let Some(v) = get("HORAI_K8S_POD_IP").or_else(|| get("POD_IP")) {
            let key = if vars.contains_key("HORAI_K8S_POD_IP") {
                "HORAI_K8S_POD_IP"
            } else {
                "POD_IP"
            };
            self.network.k8s_pod_ip = Some(v.clone());
            // Do not force management POD_IP as advertised_address when a dedicated data-plane
            // interface (e.g. Multus/OVS net1) is configured; let DDS auto-track the data NIC IP.
            let separated_data_nic = self.network.k8s_multus_network.is_some()
                || applied.iter().any(|k| k == "HORAI_INTERFACE")
                    && self
                        .network
                        .interface
                        .as_deref()
                        .is_some_and(|i| i != "0.0.0.0" && i != v);
            if self.network.advertised_address.is_none() && !separated_data_nic {
                self.network.advertised_address = Some(v);
            }
            applied.push(key.into());
        }
        if let Some(v) = get("HORAI_MTU")
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|m| (MIN_MTU..=MAX_MTU).contains(m))
        {
            self.network.mtu = Some(v);
            applied.push("HORAI_MTU".into());
        }

        // Keep multicast & DDS discovery coherent when overrides disable multicast.
        if !self.network.multicast_enabled
            && self.network.dds_discovery == DdsDiscoveryMode::Multicast
        {
            self.network.dds_discovery = DdsDiscoveryMode::Unicast;
        }
        applied
    }

    pub fn summary(&self, configured: bool) -> EnvironmentSummary {
        EnvironmentSummary {
            configured,
            mode: self.mode,
            environment: self.environment,
            detected_env: detect_environment(),
            transport: self.transport,
            bind: format!("{}:{}", self.network.bind_host, self.network.bind_port),
            target: format!("{}:{}", self.network.target_host, self.network.target_port),
            dds_discovery: self.network.dds_discovery,
            multicast_enabled: self.network.multicast_enabled,
        }
    }
}

/// Maps active `HORAI_*` / `POD_*` environment variable names to canonical profile field paths.
pub fn locked_fields_for_overrides(env_overrides: &[String]) -> Vec<String> {
    let mut locked = Vec::new();
    let mut push = |field: &str| {
        if !locked.iter().any(|existing: &String| existing == field) {
            locked.push(field.to_owned());
        }
    };
    for var in env_overrides {
        match var.as_str() {
            "HORAI_ENV" => push("environment"),
            "HORAI_CONNECTION_MODE" => push("mode"),
            "HORAI_TRANSPORT" => push("transport"),
            "HORAI_BIND_HOST" => push("network.bind_host"),
            "HORAI_BIND_PORT" => push("network.bind_port"),
            "HORAI_TARGET_HOST" => push("network.target_host"),
            "HORAI_TARGET_PORT" => push("network.target_port"),
            "HORAI_INTERFACE" => push("network.interface"),
            "HORAI_ADVERTISED_ADDR" => push("network.advertised_address"),
            "HORAI_MULTICAST_ENABLED" => push("network.multicast_enabled"),
            "HORAI_MULTICAST_GROUP" => push("network.multicast_group"),
            "HORAI_UNICAST_PEERS" => push("network.unicast_peers"),
            "HORAI_DDS_DOMAIN" => push("network.dds_domain"),
            "HORAI_DDS_DISCOVERY" => push("network.dds_discovery"),
            "HORAI_DDS_DATA_PORT" => push("network.dds_data_port"),
            "HORAI_DOCKER_NETWORK" => push("network.docker_network_mode"),
            "HORAI_K8S_NAMESPACE" | "POD_NAMESPACE" => push("network.k8s_namespace"),
            "HORAI_K8S_SERVICE_DNS" => push("network.k8s_service_dns"),
            "HORAI_K8S_MULTUS_NETWORK" => push("network.k8s_multus_network"),
            "HORAI_MTU" => push("network.mtu"),
            "HORAI_K8S_POD_IP" | "POD_IP" => {
                push("network.k8s_pod_ip");
                let separated_data_nic = env_overrides
                    .iter()
                    .any(|v| v == "HORAI_K8S_MULTUS_NETWORK" || v == "HORAI_INTERFACE");
                if !separated_data_nic
                    && !env_overrides.iter().any(|v| v == "HORAI_ADVERTISED_ADDR")
                {
                    push("network.advertised_address");
                }
            }
            _ => {}
        }
    }
    locked
}

/// Resolves an interface string (either an IPv4 address or OS interface name such as `eth0`/`net1`)
/// against a provided interface list.
pub fn resolve_interface_ipv4_from(
    interface: &str,
    interfaces: &[packet::NetInterface],
) -> Option<Ipv4Addr> {
    let trimmed = interface.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    interfaces
        .iter()
        .filter(|iface| !iface.is_ipv6)
        .find(|iface| iface.name.eq_ignore_ascii_case(trimmed))
        .and_then(|iface| iface.ip.parse::<Ipv4Addr>().ok())
}

/// Resolves the OS-reported MTU for an interface name or IPv4 address from a provided list.
pub fn resolve_interface_mtu_from(
    interface: &str,
    interfaces: &[packet::NetInterface],
) -> Option<u32> {
    let trimmed = interface.trim();
    if trimmed.is_empty() || trimmed == "0.0.0.0" {
        return None;
    }
    interfaces
        .iter()
        .filter(|iface| !iface.is_ipv6)
        .find(|iface| iface.ip == trimmed || iface.name.eq_ignore_ascii_case(trimmed))
        .and_then(|iface| iface.mtu)
}

/// Resolves an interface string (either an IPv4 address or OS interface name such as `eth0`/`en0`)
/// to an IPv4 address.
pub fn resolve_interface_ipv4(interface: &str) -> Option<Ipv4Addr> {
    let trimmed = interface.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    resolve_interface_ipv4_from(trimmed, &packet::list_interfaces())
}

/// Detects the underlying host OS.
pub fn detect_os() -> TargetEnvironment {
    if cfg!(target_os = "windows") {
        TargetEnvironment::Windows
    } else if cfg!(target_os = "macos") {
        TargetEnvironment::Macos
    } else {
        TargetEnvironment::Linux
    }
}

/// Detects the current runtime environment (Kubernetes -> Docker -> host OS).
pub fn detect_environment() -> TargetEnvironment {
    if env_nonempty("KUBERNETES_SERVICE_HOST").is_some() {
        return TargetEnvironment::Kubernetes;
    }
    if env_nonempty("HORAI_DOCKER").is_some_and(|v| parse_bool(&v) == Some(true))
        || Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
    {
        return TargetEnvironment::Docker;
    }
    detect_os()
}

/// Built-in presets covering Linux, Windows, macOS, Docker (bridge & host), and Kubernetes.
pub fn builtin_presets() -> Vec<EnvironmentPreset> {
    let mut docker_host =
        EnvironmentProfile::for_environment(TargetEnvironment::Docker, ConnectionMode::Docker);
    docker_host.network.docker_network_mode = Some(DockerNetworkMode::Host);
    docker_host.network.multicast_enabled = true;
    docker_host.network.dds_discovery = DdsDiscoveryMode::Multicast;
    docker_host.network.advertised_address = None;
    docker_host.network.unicast_peers.clear();
    docker_host.network.target_host = "127.0.0.1".into();

    let mut docker_ovs =
        EnvironmentProfile::for_environment(TargetEnvironment::Docker, ConnectionMode::Docker);
    docker_ovs.network.docker_network_mode = Some(DockerNetworkMode::Ovs);
    docker_ovs.network.interface = Some("eth1".into());
    docker_ovs.network.advertised_address = None;
    docker_ovs.network.multicast_enabled = true;
    docker_ovs.network.multicast_group = Some("239.255.0.1".into());
    docker_ovs.network.dds_discovery = DdsDiscoveryMode::Multicast;
    docker_ovs.network.unicast_peers.clear();
    docker_ovs.network.mtu = Some(1450);

    let mut docker_macvlan =
        EnvironmentProfile::for_environment(TargetEnvironment::Docker, ConnectionMode::Docker);
    docker_macvlan.network.docker_network_mode = Some(DockerNetworkMode::Macvlan);
    docker_macvlan.network.interface = Some("eth1".into());
    docker_macvlan.network.advertised_address = None;
    docker_macvlan.network.multicast_enabled = true;
    docker_macvlan.network.multicast_group = Some("239.255.0.1".into());
    docker_macvlan.network.dds_discovery = DdsDiscoveryMode::Multicast;
    docker_macvlan.network.unicast_peers.clear();

    let mut k8s_multus_ovs = EnvironmentProfile::for_environment(
        TargetEnvironment::Kubernetes,
        ConnectionMode::Kubernetes,
    );
    k8s_multus_ovs.network.k8s_multus_network = Some("horai-ovs-data".into());
    k8s_multus_ovs.network.interface = Some("net1".into());
    k8s_multus_ovs.network.advertised_address = None;
    k8s_multus_ovs.network.multicast_enabled = true;
    k8s_multus_ovs.network.multicast_group = Some("239.255.0.1".into());
    k8s_multus_ovs.network.dds_discovery = DdsDiscoveryMode::Multicast;
    k8s_multus_ovs.network.mtu = Some(1450);

    vec![
        EnvironmentPreset {
            id: "linux-local".into(),
            label: "Linux · Local Loopback".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Linux,
                ConnectionMode::Local,
            ),
        },
        EnvironmentPreset {
            id: "linux-lan".into(),
            label: "Linux · LAN Network".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Linux,
                ConnectionMode::Lan,
            ),
        },
        EnvironmentPreset {
            id: "windows-local".into(),
            label: "Windows · Local Loopback".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Windows,
                ConnectionMode::Local,
            ),
        },
        EnvironmentPreset {
            id: "windows-lan".into(),
            label: "Windows · LAN Network".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Windows,
                ConnectionMode::Lan,
            ),
        },
        EnvironmentPreset {
            id: "macos-local".into(),
            label: "macOS · Local Loopback".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Macos,
                ConnectionMode::Local,
            ),
        },
        EnvironmentPreset {
            id: "macos-lan".into(),
            label: "macOS · LAN Network".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Macos,
                ConnectionMode::Lan,
            ),
        },
        EnvironmentPreset {
            id: "docker-bridge".into(),
            label: "Docker · Bridge (NAT / Unicast)".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Docker,
                ConnectionMode::Docker,
            ),
        },
        EnvironmentPreset {
            id: "docker-host".into(),
            label: "Docker · Host Network (Multicast)".into(),
            profile: docker_host,
        },
        EnvironmentPreset {
            id: "docker-ovs".into(),
            label: "Docker · OVS / Private L2 Bridge (Multicast)".into(),
            profile: docker_ovs,
        },
        EnvironmentPreset {
            id: "docker-macvlan".into(),
            label: "Docker · Macvlan L2 Bridge (Multicast)".into(),
            profile: docker_macvlan,
        },
        EnvironmentPreset {
            id: "kubernetes-headless".into(),
            label: "Kubernetes · Pod / Headless DNS (Unicast)".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Kubernetes,
                ConnectionMode::Kubernetes,
            ),
        },
        EnvironmentPreset {
            id: "kubernetes-multus-ovs".into(),
            label: "Kubernetes · Multus + OVS Secondary NIC (net1)".into(),
            profile: k8s_multus_ovs,
        },
    ]
}

fn is_valid_host_port(value: &str) -> bool {
    if value.is_empty() || value.contains(char::is_whitespace) {
        return false;
    }
    if value.parse::<SocketAddr>().is_ok() {
        return true;
    }
    // Allow hostname:port (e.g. horai-0.horai-headless.default.svc.cluster.local:7400)
    let Some((host, port)) = value.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && !host.contains(':')
        && port.parse::<u16>().is_ok_and(|p| p > 0)
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEnvironment {
    configured: bool,
    profile: EnvironmentProfile,
}

/// Persists the operator's chosen connection mode & environment profile.
pub struct EnvironmentStore {
    path: Option<PathBuf>,
    memory: Mutex<Option<StoredEnvironment>>,
}

impl EnvironmentStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            memory: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<StoredEnvironment>> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_stored(&self, memory: &Option<StoredEnvironment>) -> Result<Option<StoredEnvironment>> {
        let Some(path) = &self.path else {
            return Ok(memory.clone());
        };
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| Error::Backend(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_stored(
        &self,
        memory: &mut Option<StoredEnvironment>,
        stored: StoredEnvironment,
    ) -> Result<()> {
        let Some(path) = &self.path else {
            *memory = Some(stored);
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(&stored).map_err(|e| Error::Backend(e.to_string()))?;
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, json)?;
        Ok(std::fs::rename(&temporary, path)?)
    }

    /// Loads the effective state (persisted profile or detected default, with `HORAI_*` overrides).
    pub fn load(&self) -> Result<EnvironmentState> {
        let vars: BTreeMap<String, String> = env::vars().collect();
        self.load_with_vars(&vars)
    }

    /// Testable variant of [`load`](Self::load) using an explicit environment variable map.
    pub fn load_with_vars(&self, vars: &BTreeMap<String, String>) -> Result<EnvironmentState> {
        let guard = self.lock();
        let stored = self.read_stored(&guard)?;
        let detected_os = detect_os();
        let detected_env = detect_environment();

        let (mut configured, mut profile) = match stored {
            Some(s) => (s.configured, s.profile),
            None => {
                let default_mode = match detected_env {
                    TargetEnvironment::Docker => ConnectionMode::Docker,
                    TargetEnvironment::Kubernetes => ConnectionMode::Kubernetes,
                    _ => ConnectionMode::Local,
                };
                (
                    false,
                    EnvironmentProfile::for_environment(detected_env, default_mode),
                )
            }
        };

        let env_overrides = profile.apply_overrides_from(vars);
        let locked_fields = locked_fields_for_overrides(&env_overrides);
        if env_overrides
            .iter()
            .any(|k| k == "HORAI_ENV" || k == "HORAI_CONNECTION_MODE")
        {
            configured = true;
        }

        let interfaces = packet::list_interfaces();
        let resolved_interface_ip = profile
            .network
            .resolve_data_ipv4_from(&interfaces)
            .map(|ip| ip.to_string());
        let detected_mtu = profile.network.detected_mtu_from(&interfaces);
        let effective_mtu = profile.network.effective_mtu_from(&interfaces);
        let safe_udp_payload = profile.network.safe_udp_payload_from(&interfaces);

        Ok(EnvironmentState {
            configured,
            detected_os,
            detected_env,
            profile,
            env_overrides,
            locked_fields,
            ignored_locked_fields: Vec::new(),
            resolved_interface_ip,
            detected_mtu,
            effective_mtu,
            safe_udp_payload,
            presets: builtin_presets(),
        })
    }

    /// Validates and persists the operator's profile, returning the resulting effective state.
    pub fn save(&self, mut profile: EnvironmentProfile) -> Result<EnvironmentState> {
        profile.normalize();
        profile.validate().map_err(|e| Error::Config(e.message))?;
        {
            let mut guard = self.lock();
            self.write_stored(
                &mut guard,
                StoredEnvironment {
                    configured: true,
                    profile,
                },
            )?;
        }
        self.load()
    }

    /// Atomically patches the stored environment profile (supporting flat or nested `network`
    /// fields, `preset`, explicit JSON `null`, and `clear_fields`) and reports any fields ignored
    /// due to active `HORAI_*` / `POD_*` locks.
    pub fn patch(
        &self,
        patch: &serde_json::Value,
    ) -> std::result::Result<EnvironmentState, PatchError> {
        let vars: BTreeMap<String, String> = env::vars().collect();
        self.patch_with_vars(patch, &vars)
    }

    /// Testable variant of [`patch`](Self::patch) using an explicit environment variable map.
    pub fn patch_with_vars(
        &self,
        patch: &serde_json::Value,
        vars: &BTreeMap<String, String>,
    ) -> std::result::Result<EnvironmentState, PatchError> {
        let Some(obj) = patch.as_object() else {
            return Err(PatchError::Validation(ValidationError {
                field: "body",
                message: "environment patch must be a JSON object".into(),
            }));
        };

        reject_unknown_fields(obj)?;

        let mut guard = self.lock();
        let stored = self
            .read_stored(&guard)
            .map_err(|e| PatchError::Storage(e.to_string()))?;
        let detected_os = detect_os();
        let detected_env = detect_environment();

        let mut profile = if let Some(preset_val) = obj.get("preset").filter(|v| !v.is_null()) {
            let Some(preset_id) = preset_val.as_str() else {
                return Err(PatchError::Validation(ValidationError {
                    field: "preset",
                    message: "preset must be a string".into(),
                }));
            };
            builtin_presets()
                .into_iter()
                .find(|p| p.id == preset_id)
                .map(|p| p.profile)
                .ok_or_else(|| {
                    PatchError::Validation(ValidationError {
                        field: "preset",
                        message: format!("unknown environment preset '{preset_id}'"),
                    })
                })?
        } else if let Some(s) = stored {
            s.profile
        } else {
            let default_mode = match detected_env {
                TargetEnvironment::Docker => ConnectionMode::Docker,
                TargetEnvironment::Kubernetes => ConnectionMode::Kubernetes,
                _ => ConnectionMode::Local,
            };
            EnvironmentProfile::for_environment(detected_env, default_mode)
        };

        let mut touched: Vec<String> = Vec::new();
        let mut mark = |canonical: &str| {
            if !touched.iter().any(|f| f == canonical) {
                touched.push(canonical.to_owned());
            }
        };

        if let Some(v) = obj.get("mode").filter(|v| !v.is_null()) {
            let parsed = v.as_str().and_then(ConnectionMode::parse).ok_or_else(|| {
                PatchError::Validation(ValidationError {
                    field: "mode",
                    message: "invalid connection mode".into(),
                })
            })?;
            profile.mode = parsed;
            mark("mode");
        }
        if let Some(v) = obj.get("environment").filter(|v| !v.is_null()) {
            let parsed = v
                .as_str()
                .and_then(TargetEnvironment::parse)
                .ok_or_else(|| {
                    PatchError::Validation(ValidationError {
                        field: "environment",
                        message: "invalid target environment".into(),
                    })
                })?;
            profile.environment = parsed;
            mark("environment");
        }
        if let Some(v) = obj.get("transport").filter(|v| !v.is_null()) {
            let parsed = v
                .as_str()
                .and_then(DefaultTransport::parse)
                .ok_or_else(|| {
                    PatchError::Validation(ValidationError {
                        field: "transport",
                        message: "invalid default transport".into(),
                    })
                })?;
            profile.transport = parsed;
            mark("transport");
        }

        // Support both nested `network: { ... }` and flat network fields at top level.
        if let Some(net_val) = obj.get("network").filter(|v| !v.is_null()) {
            let Some(net_obj) = net_val.as_object() else {
                return Err(PatchError::Validation(ValidationError {
                    field: "network",
                    message: "network must be a JSON object".into(),
                }));
            };
            apply_network_patch(&mut profile.network, net_obj, &mut mark)?;
        }
        apply_network_patch(&mut profile.network, obj, &mut mark)?;

        if let Some(clear_val) = obj.get("clear_fields").filter(|v| !v.is_null()) {
            let Some(arr) = clear_val.as_array() else {
                return Err(PatchError::Validation(ValidationError {
                    field: "clear_fields",
                    message: "clear_fields must be an array of field names".into(),
                }));
            };
            for item in arr {
                let Some(name) = item.as_str() else {
                    return Err(PatchError::Validation(ValidationError {
                        field: "clear_fields",
                        message: "clear_fields entries must be strings".into(),
                    }));
                };
                clear_optional_field(&mut profile.network, name, &mut mark)?;
            }
        }

        profile.normalize();
        profile.validate().map_err(PatchError::Validation)?;

        self.write_stored(
            &mut guard,
            StoredEnvironment {
                configured: true,
                profile: profile.clone(),
            },
        )
        .map_err(|e| PatchError::Storage(e.to_string()))?;

        let requested = profile.clone();
        let mut effective = profile;
        let env_overrides = effective.apply_overrides_from(vars);
        let locked_fields = locked_fields_for_overrides(&env_overrides);
        // A preset asks for all of its fields, but only a different value is worth a warning.
        let from_preset = if obj.get("preset").is_some_and(|v| !v.is_null()) {
            differing_fields(&requested, &effective)
        } else {
            Vec::new()
        };
        let ignored_locked_fields: Vec<String> = locked_fields
            .iter()
            .filter(|f| touched.contains(f) || from_preset.contains(f))
            .cloned()
            .collect();

        let interfaces = packet::list_interfaces();
        let resolved_interface_ip = effective
            .network
            .resolve_data_ipv4_from(&interfaces)
            .map(|ip| ip.to_string());
        let detected_mtu = effective.network.detected_mtu_from(&interfaces);
        let effective_mtu = effective.network.effective_mtu_from(&interfaces);
        let safe_udp_payload = effective.network.safe_udp_payload_from(&interfaces);

        Ok(EnvironmentState {
            configured: true,
            detected_os,
            detected_env,
            profile: effective,
            env_overrides,
            locked_fields,
            ignored_locked_fields,
            resolved_interface_ip,
            detected_mtu,
            effective_mtu,
            safe_udp_payload,
            presets: builtin_presets(),
        })
    }

    /// Resets the stored environment profile to a named preset or back to the detected default.
    pub fn reset(
        &self,
        preset_id: Option<&str>,
    ) -> std::result::Result<EnvironmentState, PatchError> {
        let vars: BTreeMap<String, String> = env::vars().collect();
        self.reset_with_vars(preset_id, &vars)
    }

    /// Testable variant of [`reset`](Self::reset).
    pub fn reset_with_vars(
        &self,
        preset_id: Option<&str>,
        vars: &BTreeMap<String, String>,
    ) -> std::result::Result<EnvironmentState, PatchError> {
        {
            let mut guard = self.lock();
            if let Some(id) = preset_id.map(str::trim).filter(|s| !s.is_empty()) {
                let profile = builtin_presets()
                    .into_iter()
                    .find(|p| p.id == id)
                    .map(|p| p.profile)
                    .ok_or_else(|| {
                        PatchError::Validation(ValidationError {
                            field: "preset",
                            message: format!("unknown environment preset '{id}'"),
                        })
                    })?;
                self.write_stored(
                    &mut guard,
                    StoredEnvironment {
                        configured: true,
                        profile,
                    },
                )
                .map_err(|e| PatchError::Storage(e.to_string()))?;
            } else {
                *guard = None;
                if let Some(path) = &self.path {
                    match std::fs::remove_file(path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == ErrorKind::NotFound => {}
                        Err(e) => return Err(PatchError::Storage(e.to_string())),
                    }
                }
            }
        }
        self.load_with_vars(vars)
            .map_err(|e| PatchError::Storage(e.to_string()))
    }
}

const PROFILE_FIELDS: [&str; 3] = ["mode", "environment", "transport"];
const NETWORK_FIELDS: [&str; 18] = [
    "bind_host",
    "bind_port",
    "target_host",
    "target_port",
    "interface",
    "advertised_address",
    "multicast_enabled",
    "multicast_group",
    "unicast_peers",
    "dds_domain",
    "dds_discovery",
    "dds_data_port",
    "docker_network_mode",
    "k8s_namespace",
    "k8s_service_dns",
    "k8s_pod_ip",
    "k8s_multus_network",
    "mtu",
];

/// A misspelled field would otherwise look like a successful change.
fn reject_unknown_fields(
    patch: &serde_json::Map<String, serde_json::Value>,
) -> std::result::Result<(), PatchError> {
    let top = |name: &str| {
        ["preset", "network", "clear_fields"].contains(&name)
            || PROFILE_FIELDS.contains(&name)
            || NETWORK_FIELDS.contains(&name)
    };
    let nested = patch.get("network").and_then(|v| v.as_object());
    let unknown = patch.keys().find(|name| !top(name)).or_else(|| {
        nested.and_then(|net| {
            net.keys()
                .find(|name| !NETWORK_FIELDS.contains(&name.as_str()))
        })
    });
    match unknown {
        Some(name) => Err(PatchError::Validation(ValidationError {
            field: "body",
            message: format!("unknown environment field '{name}'"),
        })),
        None => Ok(()),
    }
}

/// Canonical paths of the fields whose values are not the same in both profiles.
fn differing_fields(a: &EnvironmentProfile, b: &EnvironmentProfile) -> Vec<String> {
    let value = |p: &EnvironmentProfile| serde_json::to_value(p).unwrap_or_default();
    let (a, b) = (value(a), value(b));
    let top = PROFILE_FIELDS.iter().filter(|f| a[**f] != b[**f]);
    let net = NETWORK_FIELDS
        .iter()
        .filter(|f| a["network"][**f] != b["network"][**f]);
    top.map(|f| (*f).to_owned())
        .chain(net.map(|f| format!("network.{f}")))
        .collect()
}

/// Error returned by [`EnvironmentStore::patch`] or [`EnvironmentStore::reset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchError {
    Validation(ValidationError),
    Storage(String),
}

fn opt_string_field(
    val: &serde_json::Value,
    field: &'static str,
) -> std::result::Result<Option<String>, PatchError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(PatchError::Validation(ValidationError {
            field,
            message: format!("{field} must be a string or null"),
        }));
    };
    let trimmed = s.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn opt_u16_field(
    val: &serde_json::Value,
    field: &'static str,
) -> std::result::Result<Option<u16>, PatchError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_u64().and_then(|n| u16::try_from(n).ok()) else {
        return Err(PatchError::Validation(ValidationError {
            field,
            message: format!("{field} must be an integer between 0 and 65535, or null"),
        }));
    };
    Ok(Some(n))
}

fn apply_network_patch(
    net: &mut NetworkProfile,
    map: &serde_json::Map<String, serde_json::Value>,
    mark: &mut impl FnMut(&str),
) -> std::result::Result<(), PatchError> {
    if let Some(v) = map.get("bind_host").filter(|v| !v.is_null()) {
        let Some(s) = v.as_str() else {
            return Err(PatchError::Validation(ValidationError {
                field: "network.bind_host",
                message: "bind_host must be a string".into(),
            }));
        };
        net.bind_host = s.to_owned();
        mark("network.bind_host");
    }
    if let Some(v) = map.get("bind_port").filter(|v| !v.is_null()) {
        net.bind_port = opt_u16_field(v, "network.bind_port")?.unwrap_or(0);
        mark("network.bind_port");
    }
    if let Some(v) = map.get("target_host").filter(|v| !v.is_null()) {
        let Some(s) = v.as_str() else {
            return Err(PatchError::Validation(ValidationError {
                field: "network.target_host",
                message: "target_host must be a string".into(),
            }));
        };
        net.target_host = s.to_owned();
        mark("network.target_host");
    }
    if let Some(v) = map.get("target_port").filter(|v| !v.is_null()) {
        net.target_port = opt_u16_field(v, "network.target_port")?.unwrap_or(0);
        mark("network.target_port");
    }
    if let Some(v) = map.get("interface") {
        net.interface = opt_string_field(v, "network.interface")?;
        mark("network.interface");
    }
    if let Some(v) = map.get("advertised_address") {
        net.advertised_address = opt_string_field(v, "network.advertised_address")?;
        mark("network.advertised_address");
    }
    if let Some(v) = map.get("multicast_enabled").filter(|v| !v.is_null()) {
        let Some(b) = v.as_bool() else {
            return Err(PatchError::Validation(ValidationError {
                field: "network.multicast_enabled",
                message: "multicast_enabled must be a boolean".into(),
            }));
        };
        net.multicast_enabled = b;
        mark("network.multicast_enabled");
    }
    if let Some(v) = map.get("multicast_group") {
        net.multicast_group = opt_string_field(v, "network.multicast_group")?;
        mark("network.multicast_group");
    }
    if let Some(v) = map.get("unicast_peers") {
        if v.is_null() {
            net.unicast_peers.clear();
        } else if let Some(arr) = v.as_array() {
            let mut peers = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(PatchError::Validation(ValidationError {
                        field: "network.unicast_peers",
                        message: "unicast_peers entries must be strings".into(),
                    }));
                };
                peers.push(s.to_owned());
            }
            net.unicast_peers = peers;
        } else {
            return Err(PatchError::Validation(ValidationError {
                field: "network.unicast_peers",
                message: "unicast_peers must be an array of host:port strings or null".into(),
            }));
        }
        mark("network.unicast_peers");
    }
    if let Some(v) = map.get("dds_domain").filter(|v| !v.is_null()) {
        net.dds_domain = opt_u16_field(v, "network.dds_domain")?.unwrap_or(0);
        mark("network.dds_domain");
    }
    if let Some(v) = map.get("dds_discovery").filter(|v| !v.is_null()) {
        let parsed = v
            .as_str()
            .and_then(DdsDiscoveryMode::parse)
            .ok_or_else(|| {
                PatchError::Validation(ValidationError {
                    field: "network.dds_discovery",
                    message: "invalid dds_discovery mode".into(),
                })
            })?;
        net.dds_discovery = parsed;
        mark("network.dds_discovery");
    }
    if let Some(v) = map.get("dds_data_port") {
        net.dds_data_port = opt_u16_field(v, "network.dds_data_port")?.filter(|p| *p > 0);
        mark("network.dds_data_port");
    }
    if let Some(v) = map.get("docker_network_mode") {
        if v.is_null() {
            net.docker_network_mode = None;
        } else {
            let parsed = v
                .as_str()
                .and_then(DockerNetworkMode::parse)
                .ok_or_else(|| {
                    PatchError::Validation(ValidationError {
                        field: "network.docker_network_mode",
                        message: "invalid docker_network_mode".into(),
                    })
                })?;
            net.docker_network_mode = Some(parsed);
        }
        mark("network.docker_network_mode");
    }
    if let Some(v) = map.get("k8s_namespace") {
        net.k8s_namespace = opt_string_field(v, "network.k8s_namespace")?;
        mark("network.k8s_namespace");
    }
    if let Some(v) = map.get("k8s_service_dns") {
        net.k8s_service_dns = opt_string_field(v, "network.k8s_service_dns")?;
        mark("network.k8s_service_dns");
    }
    if let Some(v) = map.get("k8s_pod_ip") {
        net.k8s_pod_ip = opt_string_field(v, "network.k8s_pod_ip")?;
        mark("network.k8s_pod_ip");
    }
    if let Some(v) = map.get("k8s_multus_network") {
        net.k8s_multus_network = opt_string_field(v, "network.k8s_multus_network")?;
        mark("network.k8s_multus_network");
    }
    if let Some(v) = map.get("mtu") {
        net.mtu = opt_u16_field(v, "network.mtu")?;
        mark("network.mtu");
    }
    Ok(())
}

fn clear_optional_field(
    net: &mut NetworkProfile,
    name: &str,
    mark: &mut impl FnMut(&str),
) -> std::result::Result<(), PatchError> {
    let key = name.trim().strip_prefix("network.").unwrap_or(name.trim());
    match key {
        "interface" => {
            net.interface = None;
            mark("network.interface");
        }
        "advertised_address" => {
            net.advertised_address = None;
            mark("network.advertised_address");
        }
        "multicast_group" => {
            net.multicast_group = None;
            mark("network.multicast_group");
        }
        "unicast_peers" => {
            net.unicast_peers.clear();
            mark("network.unicast_peers");
        }
        "dds_data_port" => {
            net.dds_data_port = None;
            mark("network.dds_data_port");
        }
        "docker_network_mode" => {
            net.docker_network_mode = None;
            mark("network.docker_network_mode");
        }
        "k8s_namespace" => {
            net.k8s_namespace = None;
            mark("network.k8s_namespace");
        }
        "k8s_service_dns" => {
            net.k8s_service_dns = None;
            mark("network.k8s_service_dns");
        }
        "k8s_pod_ip" => {
            net.k8s_pod_ip = None;
            mark("network.k8s_pod_ip");
        }
        "k8s_multus_network" => {
            net.k8s_multus_network = None;
            mark("network.k8s_multus_network");
        }
        "mtu" => {
            net.mtu = None;
            mark("network.mtu");
        }
        other => {
            return Err(PatchError::Validation(ValidationError {
                field: "clear_fields",
                message: format!("field '{other}' cannot be cleared"),
            }));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_all_five_environments_and_validate() {
        let presets = builtin_presets();
        for env in [
            TargetEnvironment::Linux,
            TargetEnvironment::Windows,
            TargetEnvironment::Macos,
            TargetEnvironment::Docker,
            TargetEnvironment::Kubernetes,
        ] {
            assert!(
                presets.iter().any(|p| p.profile.environment == env),
                "missing preset for {env:?}"
            );
        }
        for preset in &presets {
            assert!(
                preset.profile.validate().is_ok(),
                "preset {} failed validation: {:?}",
                preset.id,
                preset.profile.validate()
            );
        }
    }

    #[test]
    fn validation_catches_invalid_network_settings() {
        let mut p =
            EnvironmentProfile::for_environment(TargetEnvironment::Linux, ConnectionMode::Local);
        p.network.dds_domain = 250;
        assert_eq!(p.validate().unwrap_err().field, "network.dds_domain");

        p.network.dds_domain = 10;
        p.network.multicast_group = Some("10.0.0.1".into());
        assert_eq!(p.validate().unwrap_err().field, "network.multicast_group");

        p.network.multicast_group = Some("239.255.0.1".into());
        p.network.unicast_peers = vec!["bad peer".into()];
        assert_eq!(p.validate().unwrap_err().field, "network.unicast_peers");

        p.network.unicast_peers =
            vec!["horai-0.horai-headless.default.svc.cluster.local:7400".into()];
        p.network.multicast_enabled = false;
        p.network.dds_discovery = DdsDiscoveryMode::Multicast;
        assert_eq!(p.validate().unwrap_err().field, "network.dds_discovery");

        p.network.dds_discovery = DdsDiscoveryMode::Unicast;
        assert!(p.validate().is_ok());
    }

    #[test]
    fn env_overrides_apply_kubernetes_and_docker_settings() {
        let mut profile =
            EnvironmentProfile::for_environment(TargetEnvironment::Linux, ConnectionMode::Local);
        let mut vars = BTreeMap::new();
        vars.insert("HORAI_ENV".into(), "kubernetes".into());
        vars.insert("HORAI_CONNECTION_MODE".into(), "kubernetes".into());
        vars.insert("HORAI_BIND_HOST".into(), "0.0.0.0".into());
        vars.insert("HORAI_BIND_PORT".into(), "9100".into());
        vars.insert("HORAI_MULTICAST_ENABLED".into(), "false".into());
        vars.insert("HORAI_DDS_DISCOVERY".into(), "unicast".into());
        vars.insert(
            "HORAI_UNICAST_PEERS".into(),
            "horai-0.horai-headless.prod.svc.cluster.local:7400, 10.42.0.15:7400".into(),
        );
        vars.insert("POD_IP".into(), "10.42.0.11".into());
        vars.insert("POD_NAMESPACE".into(), "prod".into());

        let applied = profile.apply_overrides_from(&vars);
        assert!(applied.contains(&"HORAI_ENV".to_owned()));
        assert!(applied.contains(&"POD_IP".to_owned()));
        assert_eq!(profile.environment, TargetEnvironment::Kubernetes);
        assert_eq!(profile.mode, ConnectionMode::Kubernetes);
        assert_eq!(profile.network.bind_host, "0.0.0.0");
        assert_eq!(profile.network.bind_port, 9100);
        assert!(!profile.network.multicast_enabled);
        assert_eq!(profile.network.dds_discovery, DdsDiscoveryMode::Unicast);
        assert_eq!(profile.network.unicast_peers.len(), 2);
        assert_eq!(profile.network.k8s_pod_ip.as_deref(), Some("10.42.0.11"));
        assert_eq!(
            profile.network.advertised_address.as_deref(),
            Some("10.42.0.11")
        );
        assert_eq!(profile.network.k8s_namespace.as_deref(), Some("prod"));
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn store_persists_profile_across_loads() {
        let dir = env::temp_dir().join(format!("horai-env-store-{}", std::process::id()));
        let path = dir.join("runtime-profile.json");
        let store = EnvironmentStore::new(Some(path.clone()));

        let initial = store.load().unwrap();
        assert!(!initial.configured || !initial.env_overrides.is_empty());

        let docker =
            EnvironmentProfile::for_environment(TargetEnvironment::Docker, ConnectionMode::Docker);
        let saved = store.save(docker.clone()).unwrap();
        assert!(saved.configured);
        assert_eq!(saved.profile.environment, TargetEnvironment::Docker);
        assert_eq!(saved.profile.mode, ConnectionMode::Docker);

        // Reload from disk via a fresh store instance
        let reloaded = EnvironmentStore::new(Some(path)).load().unwrap();
        assert!(reloaded.configured);
        assert_eq!(reloaded.profile.environment, TargetEnvironment::Docker);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolves_loopback_ipv4_interface() {
        assert_eq!(
            resolve_interface_ipv4("127.0.0.1"),
            Some(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(
            resolve_interface_ipv4("0.0.0.0"),
            Some(Ipv4Addr::UNSPECIFIED)
        );
    }

    #[test]
    fn locked_fields_reflect_active_horai_env_overrides() {
        let store = EnvironmentStore::new(None);
        let mut vars = BTreeMap::new();
        vars.insert("HORAI_ENV".into(), "docker".into());
        vars.insert("HORAI_CONNECTION_MODE".into(), "docker".into());
        vars.insert("HORAI_BIND_HOST".into(), "0.0.0.0".into());
        vars.insert("HORAI_DDS_DATA_PORT".into(), "7401".into());
        vars.insert("HORAI_MULTICAST_ENABLED".into(), "false".into());
        vars.insert("POD_IP".into(), "10.42.0.21".into());

        let state = store.load_with_vars(&vars).unwrap();
        assert!(state.configured);
        assert_eq!(state.profile.network.dds_data_port, Some(7401));
        for expected in [
            "environment",
            "mode",
            "network.bind_host",
            "network.dds_data_port",
            "network.multicast_enabled",
            "network.k8s_pod_ip",
            "network.advertised_address",
        ] {
            assert!(
                state.locked_fields.iter().any(|f| f == expected),
                "missing locked_field '{expected}' in {:?}",
                state.locked_fields
            );
        }
    }

    #[test]
    fn multi_nic_separates_management_and_ovs_data_plane_with_mtu() {
        let nics = vec![
            packet::NetInterface {
                name: "lo".into(),
                ip: "127.0.0.1".into(),
                is_ipv6: false,
                is_loopback: true,
                is_up: true,
                broadcast: Some(Ipv4Addr::new(127, 255, 255, 255)),
                mtu: Some(65536),
            },
            packet::NetInterface {
                name: "eth0".into(),
                ip: "10.244.0.15".into(),
                is_ipv6: false,
                is_loopback: false,
                is_up: true,
                broadcast: Some(Ipv4Addr::new(10, 244, 0, 255)),
                mtu: Some(1500),
            },
            packet::NetInterface {
                name: "net1".into(),
                ip: "192.168.100.11".into(),
                is_ipv6: false,
                is_loopback: false,
                is_up: true,
                broadcast: Some(Ipv4Addr::new(192, 168, 100, 255)),
                mtu: Some(1450),
            },
        ];

        // K8s Multus + OVS: eth0 is management (POD_IP), net1 is OVS data plane.
        let mut profile = EnvironmentProfile::for_environment(
            TargetEnvironment::Kubernetes,
            ConnectionMode::Kubernetes,
        );
        let mut vars = BTreeMap::new();
        vars.insert("HORAI_ENV".into(), "kubernetes".into());
        vars.insert("HORAI_CONNECTION_MODE".into(), "kubernetes".into());
        vars.insert("HORAI_K8S_MULTUS_NETWORK".into(), "horai-ovs-data".into());
        vars.insert("HORAI_INTERFACE".into(), "net1".into());
        vars.insert("POD_IP".into(), "10.244.0.15".into());
        let applied = profile.apply_overrides_from(&vars);
        let locked = locked_fields_for_overrides(&applied);

        assert_eq!(
            profile.network.k8s_multus_network.as_deref(),
            Some("horai-ovs-data")
        );
        assert_eq!(profile.network.interface.as_deref(), Some("net1"));
        assert!(profile.network.multicast_enabled);
        assert_eq!(profile.network.dds_discovery, DdsDiscoveryMode::Multicast);
        // POD_IP (management eth0) must NOT override advertised_address when net1 data NIC is active.
        assert_eq!(profile.network.advertised_address, None);
        assert!(locked.iter().any(|f| f == "network.k8s_multus_network"));
        assert!(!locked.iter().any(|f| f == "network.advertised_address"));

        // Data bind & DDS advertised IP both auto-track net1 (192.168.100.11), not eth0 (10.244.0.15).
        assert_eq!(
            profile.network.resolve_data_ipv4_from(&nics),
            Some(Ipv4Addr::new(192, 168, 100, 11))
        );
        assert_eq!(
            profile.network.resolve_data_bind_addr_from(9000, &nics),
            "192.168.100.11:9000"
        );
        assert_eq!(
            profile.network.resolve_advertised_ipv4_from(&nics),
            Some(Ipv4Addr::new(192, 168, 100, 11))
        );

        // Explicit advertised_address takes highest priority over net1.
        profile.network.advertised_address = Some("203.0.113.5".into());
        assert_eq!(
            profile.network.resolve_advertised_ipv4_from(&nics),
            Some(Ipv4Addr::new(203, 0, 113, 5))
        );

        // Wildcard interface with no advertised_address falls back to non-loopback IPv4.
        profile.network.advertised_address = None;
        profile.network.interface = Some("0.0.0.0".into());
        assert_eq!(
            profile.network.resolve_advertised_ipv4_from(&nics),
            Some(Ipv4Addr::new(10, 244, 0, 15))
        );

        // Overlay MTU detection from net1 (1450) -> safe UDP payload 1422 B.
        profile.network.interface = Some("net1".into());
        assert_eq!(profile.network.detected_mtu_from(&nics), Some(1450));
        assert_eq!(profile.network.effective_mtu_from(&nics), 1450);
        assert_eq!(profile.network.safe_udp_payload_from(&nics), 1422);

        // Explicit HORAI_MTU overrides detected MTU.
        profile.network.mtu = Some(1400);
        assert_eq!(profile.network.effective_mtu_from(&nics), 1400);
        assert_eq!(profile.network.safe_udp_payload_from(&nics), 1372);
        assert!(profile.validate().is_ok());

        // Invalid MTU is rejected.
        profile.network.mtu = Some(400);
        assert_eq!(profile.validate().unwrap_err().field, "network.mtu");
        profile.network.mtu = Some(9500);
        assert_eq!(profile.validate().unwrap_err().field, "network.mtu");
    }

    #[test]
    fn docker_ovs_and_macvlan_modes_enable_l2_multicast_and_mtu_lock() {
        let store = EnvironmentStore::new(None);
        let mut vars = BTreeMap::new();
        vars.insert("HORAI_ENV".into(), "docker".into());
        vars.insert("HORAI_CONNECTION_MODE".into(), "docker".into());
        vars.insert("HORAI_DOCKER_NETWORK".into(), "ovs".into());
        vars.insert("HORAI_INTERFACE".into(), "eth1".into());
        vars.insert("HORAI_MTU".into(), "1450".into());

        let state = store.load_with_vars(&vars).unwrap();
        assert_eq!(
            state.profile.network.docker_network_mode,
            Some(DockerNetworkMode::Ovs)
        );
        assert!(state.profile.network.multicast_enabled);
        assert_eq!(
            state.profile.network.dds_discovery,
            DdsDiscoveryMode::Multicast
        );
        assert_eq!(state.profile.network.mtu, Some(1450));
        assert_eq!(state.effective_mtu, 1450);
        assert_eq!(state.safe_udp_payload, 1422);
        assert!(state.locked_fields.iter().any(|f| f == "network.mtu"));
        assert!(state
            .locked_fields
            .iter()
            .any(|f| f == "network.docker_network_mode"));

        // Macvlan mode also parses and supports L2 multicast.
        assert_eq!(
            DockerNetworkMode::parse("macvlan"),
            Some(DockerNetworkMode::Macvlan)
        );
        assert!(DockerNetworkMode::Macvlan.supports_l2_multicast());
        assert!(!DockerNetworkMode::Bridge.supports_l2_multicast());
    }

    #[test]
    fn patches_merge_clear_and_report_locked_fields() {
        let store = EnvironmentStore::new(None);
        let none = BTreeMap::new();
        let patch = |value: serde_json::Value, vars: &BTreeMap<String, String>| {
            store.patch_with_vars(&value, vars)
        };
        let first = patch(
            serde_json::json!({"mode": "lan", "network": {"interface": "eth9", "mtu": 1450},
                "k8s_namespace": "robots"}),
            &none,
        )
        .unwrap();
        assert_eq!(first.profile.network.interface.as_deref(), Some("eth9"));
        assert!(first.ignored_locked_fields.is_empty());

        // Null and clear_fields reset, everything else stays.
        let cleared = patch(
            serde_json::json!({"interface": null, "clear_fields": ["network.mtu"]}),
            &none,
        )
        .unwrap();
        let network = &cleared.profile.network;
        assert_eq!((&network.interface, network.mtu), (&None, None));
        assert_eq!(network.k8s_namespace.as_deref(), Some("robots"));
        assert_eq!(cleared.profile.mode, ConnectionMode::Lan);

        // A refused patch changes nothing, not even its valid part.
        for bad in [
            serde_json::json!({"mode": "docker", "mtu": 1}),
            serde_json::json!({"mode": "docker", "interfaec": "eth0"}),
            serde_json::json!({"mode": "docker", "network": {"nic": "eth0"}}),
            serde_json::json!({"mode": "docker", "clear_fields": ["bind_host"]}),
        ] {
            assert!(
                matches!(patch(bad.clone(), &none), Err(PatchError::Validation(_))),
                "{bad}"
            );
        }
        let state = store.load_with_vars(&none).unwrap();
        assert_eq!(state.profile.mode, ConnectionMode::Lan);

        let vars = BTreeMap::from([("HORAI_MTU".to_owned(), "1400".to_owned())]);
        let locked = patch(serde_json::json!({"mtu": 1300, "bind_port": 7}), &vars).unwrap();
        assert_eq!(locked.ignored_locked_fields, ["network.mtu"]);
        assert_eq!(locked.profile.network.mtu, Some(1400));
        // What was asked for is kept for when the lock goes away.
        let later = store.load_with_vars(&none).unwrap();
        assert_eq!(later.profile.network.mtu, Some(1300));
        let preset = patch(serde_json::json!({"preset": "docker-ovs"}), &vars).unwrap();
        assert_eq!(preset.ignored_locked_fields, ["network.mtu"]);

        let reset = store.reset_with_vars(None, &none).unwrap();
        assert!(!reset.configured);
        assert_eq!(reset.profile.network.mtu, None);
        assert!(store.reset_with_vars(Some("nope"), &none).is_err());
    }
}
