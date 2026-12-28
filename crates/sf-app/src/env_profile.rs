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

/// Docker container networking mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockerNetworkMode {
    #[default]
    Bridge,
    Host,
}

impl DockerNetworkMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "bridge" => Some(Self::Bridge),
            "host" => Some(Self::Host),
            _ => None,
        }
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
    /// Network interface name (e.g. `eth0`, `en0`) or IPv4 address.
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
        }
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
    pub presets: Vec<EnvironmentPreset>,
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
                network.bind_host = "0.0.0.0".into();
                network.bind_port = 9000;
                network.target_host = svc_dns.clone();
                network.target_port = 9000;
                network.interface = pod_ip.clone().or_else(|| Some("0.0.0.0".into()));
                network.advertised_address = pod_ip.clone();
                network.multicast_enabled = false;
                network.multicast_group = None;
                network.unicast_peers = vec![format!("{svc_dns}:7400")];
                network.dds_discovery = DdsDiscoveryMode::Unicast;
                network.dds_data_port = Some(7401);
                network.k8s_namespace = Some(ns);
                network.k8s_service_dns = Some(svc_dns);
                network.k8s_pod_ip = pod_ip;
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
            if v == DockerNetworkMode::Host
                && !applied.iter().any(|k| k == "HORAI_MULTICAST_ENABLED")
            {
                self.network.multicast_enabled = true;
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
        if let Some(v) = get("HORAI_K8S_POD_IP").or_else(|| get("POD_IP")) {
            let key = if vars.contains_key("HORAI_K8S_POD_IP") {
                "HORAI_K8S_POD_IP"
            } else {
                "POD_IP"
            };
            self.network.k8s_pod_ip = Some(v.clone());
            if self.network.advertised_address.is_none() {
                self.network.advertised_address = Some(v);
            }
            applied.push(key.into());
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
            "HORAI_K8S_POD_IP" | "POD_IP" => {
                push("network.k8s_pod_ip");
                if !env_overrides.iter().any(|v| v == "HORAI_ADVERTISED_ADDR") {
                    push("network.advertised_address");
                }
            }
            _ => {}
        }
    }
    locked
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
    packet::list_interfaces()
        .into_iter()
        .filter(|iface| !iface.is_ipv6)
        .find(|iface| iface.name.eq_ignore_ascii_case(trimmed))
        .and_then(|iface| iface.ip.parse::<Ipv4Addr>().ok())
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
            id: "kubernetes-headless".into(),
            label: "Kubernetes · Pod / Headless DNS (Unicast)".into(),
            profile: EnvironmentProfile::for_environment(
                TargetEnvironment::Kubernetes,
                ConnectionMode::Kubernetes,
            ),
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

        Ok(EnvironmentState {
            configured,
            detected_os,
            detected_env,
            profile,
            env_overrides,
            locked_fields,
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
}
