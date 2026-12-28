//! Packet builder, checksums and OS network interface enumeration.

use crate::{parse_hex, Data};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NetInterface {
    pub name: String,
    pub ip: String,
    pub is_ipv6: bool,
    pub is_loopback: bool,
    pub is_up: bool,
    /// Address that reaches every computer in the network of this adapter; only IPv4.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broadcast: Option<std::net::Ipv4Addr>,
    /// OS-reported interface MTU in bytes, when available (e.g. 1500 standard, 1450 OVS/VXLAN).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<u32>,
}

/// Parses `netsh interface ipv4 show subinterfaces` output into a map of interface name -> MTU.
#[cfg(any(target_os = "windows", test))]
fn parse_windows_netsh_mtus(output: &str) -> HashMap<String, u32> {
    let mut map = HashMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(mtu_str) = parts.next() else {
            continue;
        };
        let Ok(mtu) = mtu_str.parse::<u32>() else {
            continue;
        };
        // Skip header or sentinel values (Windows reports u32::MAX on loopback pseudo-interface).
        if !(576..=65536).contains(&mtu) {
            continue;
        }
        // Format: <MTU> <MediaSenseState> <Bytes In> <Bytes Out> <Interface Name...>
        let Some(_media) = parts.next() else { continue };
        let Some(_in_b) = parts.next() else { continue };
        let Some(_out_b) = parts.next() else { continue };
        let name: String = parts.collect::<Vec<_>>().join(" ");
        if !name.is_empty() {
            map.insert(name.to_ascii_lowercase(), mtu);
        }
    }
    map
}

#[cfg(target_os = "windows")]
fn platform_interface_mtus() -> HashMap<String, u32> {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    type MtuCache = Mutex<Option<(Instant, HashMap<String, u32>)>>;
    static CACHE: OnceLock<MtuCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((at, map)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(5) {
                return map.clone();
            }
        }
    }
    let map = std::process::Command::new("netsh")
        .args(["interface", "ipv4", "show", "subinterfaces"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| parse_windows_netsh_mtus(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), map.clone()));
    }
    map
}

#[cfg(target_os = "linux")]
fn lookup_interface_mtu(name: &str, _cache: &HashMap<String, u32>) -> Option<u32> {
    if name.contains('/') || name.contains("..") {
        return None;
    }
    let raw = std::fs::read_to_string(format!("/sys/class/net/{name}/mtu")).ok()?;
    let mtu = raw.trim().parse::<u32>().ok()?;
    (576..=65536).contains(&mtu).then_some(mtu)
}

#[cfg(target_os = "windows")]
fn lookup_interface_mtu(name: &str, cache: &HashMap<String, u32>) -> Option<u32> {
    cache.get(&name.to_ascii_lowercase()).copied()
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn platform_interface_mtus() -> HashMap<String, u32> {
    HashMap::new()
}

#[cfg(target_os = "linux")]
fn platform_interface_mtus() -> HashMap<String, u32> {
    HashMap::new()
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn lookup_interface_mtu(name: &str, _cache: &HashMap<String, u32>) -> Option<u32> {
    let out = std::process::Command::new("ifconfig")
        .arg(name)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let idx = text.find("mtu ")?;
    let mtu = text[idx + 4..]
        .split_whitespace()
        .next()?
        .parse::<u32>()
        .ok()?;
    (576..=65536).contains(&mtu).then_some(mtu)
}

/// The last address of the network.
fn broadcast_of(address: &if_addrs::IfAddr) -> Option<std::net::Ipv4Addr> {
    let if_addrs::IfAddr::V4(v4) = address else {
        return None;
    };
    // A point-to-point link has nobody else in its network.
    (v4.prefixlen < 31).then(|| (u32::from(v4.ip) | !u32::from(v4.netmask)).into())
}

/// Lists available host network interfaces (plus explicit 0.0.0.0 wildcard entry first).
pub fn list_interfaces() -> Vec<NetInterface> {
    let mut out = vec![NetInterface {
        name: "모든 인터페이스 (Any)".into(),
        ip: "0.0.0.0".into(),
        is_ipv6: false,
        is_loopback: false,
        is_up: true,
        broadcast: None,
        mtu: None,
    }];
    let mut seen = HashSet::new();
    seen.insert("0.0.0.0".to_owned());
    let mtu_cache = platform_interface_mtus();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        let mut items: Vec<NetInterface> = ifaces
            .into_iter()
            .filter_map(|iface| {
                let ip = iface.ip();
                let ip_str = ip.to_string();
                if !seen.insert(ip_str.clone()) {
                    return None;
                }
                let is_loopback = iface.is_loopback();
                let broadcast = broadcast_of(&iface.addr);
                let mtu = lookup_interface_mtu(&iface.name, &mtu_cache);
                Some(NetInterface {
                    name: iface.name,
                    ip: ip_str,
                    is_ipv6: ip.is_ipv6(),
                    is_loopback,
                    is_up: true,
                    broadcast,
                    mtu,
                })
            })
            .collect();
        // Sort: IPv4 loopback first, then IPv4 adapters, then IPv6.
        items.sort_by_key(|i| (i.is_ipv6, !i.is_loopback, i.name.clone(), i.ip.clone()));
        out.extend(items);
    }

    if !seen.contains("127.0.0.1") {
        out.insert(
            1,
            NetInterface {
                name: "Loopback".into(),
                ip: "127.0.0.1".into(),
                is_ipv6: false,
                is_loopback: true,
                is_up: true,
                broadcast: Some(std::net::Ipv4Addr::new(127, 255, 255, 255)),
                mtu: None,
            },
        );
    }
    out
}

/// 8-bit wrapping sum checksum.
pub fn sum8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// 16-bit wrapping sum checksum.
pub fn sum16(bytes: &[u8]) -> u16 {
    bytes
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(u16::from(b)))
}

/// 8-bit XOR (BCC) checksum.
pub fn xor_bcc(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, &b| acc ^ b)
}

/// CRC-16/MODBUS (poly 0xA001 reflected, init 0xFFFF).
pub fn crc16_modbus(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in bytes {
        crc ^= u16::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF).
pub fn crc16_ccitt(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in bytes {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// One checksum implementation for building, attaching and showing. The names match the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Checksum {
    Sum8,
    Sum16,
    Xor,
    /// CRC-16/MODBUS
    Crc16m,
    /// CRC-16/CCITT-FALSE
    Crc16c,
}

impl Checksum {
    pub const ALL: [Self; 5] = [
        Self::Sum8,
        Self::Sum16,
        Self::Xor,
        Self::Crc16m,
        Self::Crc16c,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sum8 => "Sum8",
            Self::Sum16 => "Sum16",
            Self::Xor => "XOR (BCC)",
            Self::Crc16m => "CRC16-Modbus",
            Self::Crc16c => "CRC16-CCITT",
        }
    }

    /// The checksum in wire order: big endian, except Modbus which is little endian.
    pub fn compute(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Self::Sum8 => vec![sum8(bytes)],
            Self::Sum16 => sum16(bytes).to_be_bytes().to_vec(),
            Self::Xor => vec![xor_bcc(bytes)],
            Self::Crc16m => crc16_modbus(bytes).to_le_bytes().to_vec(),
            Self::Crc16c => crc16_ccitt(bytes).to_be_bytes().to_vec(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntType {
    U8,
    U16be,
    U16le,
    U32be,
    U32le,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IntValue {
    Number(i64),
    /// Decimal or `0x` hexadecimal.
    Text(String),
}

/// One building block of a packet, in the JSON shape the UI uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    /// HEX (`"02"`, `"0d 0a"`) or a name (`"STX"`, `"CRLF"`). HEX wins where both would fit.
    Ctrl {
        ctrl: String,
        #[serde(default)]
        label: Option<String>,
    },
    Hex {
        val: String,
        #[serde(default)]
        label: Option<String>,
    },
    /// Negative values are stored as two's complement.
    Int {
        #[serde(rename = "intType")]
        int_type: IntType,
        val: IntValue,
        #[serde(default)]
        label: Option<String>,
    },
    Str {
        val: String,
        #[serde(default)]
        label: Option<String>,
    },
}

/// Where a named part lies in the payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub name: String,
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Packet {
    #[serde(flatten)]
    pub data: Data,
    /// The blocks in order, then the checksum if one was attached.
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("block {block}: {message}")]
pub struct PacketError {
    /// Zero-based index of the offending block.
    pub block: usize,
    pub message: String,
}

const CONTROL_CODES: [(&str, &[u8]); 21] = [
    ("NUL", &[0x00]),
    ("SOH", &[0x01]),
    ("STX", &[0x02]),
    ("ETX", &[0x03]),
    ("EOT", &[0x04]),
    ("ENQ", &[0x05]),
    ("ACK", &[0x06]),
    ("BEL", &[0x07]),
    ("BS", &[0x08]),
    ("TAB", &[0x09]),
    ("LF", &[0x0a]),
    ("VT", &[0x0b]),
    ("FF", &[0x0c]),
    ("CR", &[0x0d]),
    ("CRLF", &[0x0d, 0x0a]),
    ("NAK", &[0x15]),
    ("SYN", &[0x16]),
    ("ETB", &[0x17]),
    ("CAN", &[0x18]),
    ("ESC", &[0x1b]),
    ("DEL", &[0x7f]),
];

impl Block {
    fn name(&self) -> String {
        let (label, kind) = match self {
            Self::Ctrl { label, .. } => (label, "CTRL"),
            Self::Hex { label, .. } => (label, "HEX"),
            Self::Int { label, .. } => (label, "INT"),
            Self::Str { label, .. } => (label, "STR"),
        };
        label.clone().unwrap_or_else(|| kind.to_owned())
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Ctrl { ctrl, .. } => parse_hex(ctrl)
                .ok()
                .or_else(|| {
                    CONTROL_CODES
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(ctrl.trim()))
                        .map(|(_, bytes)| bytes.to_vec())
                })
                .ok_or_else(|| format!("unknown control code '{ctrl}'")),
            Self::Hex { val, .. } if val.trim().is_empty() => Ok(vec![]),
            Self::Hex { val, .. } => parse_hex(val).map_err(|_| format!("invalid hex '{val}'")),
            Self::Str { val, .. } => Ok(val.as_bytes().to_vec()),
            Self::Int { int_type, val, .. } => int_bytes(*int_type, val),
        }
    }
}

fn int_bytes(int_type: IntType, value: &IntValue) -> Result<Vec<u8>, String> {
    let n = match value {
        IntValue::Number(n) => *n,
        IntValue::Text(text) => {
            let text = text.trim();
            let hex = text.strip_prefix("0x").or(text.strip_prefix("0X"));
            hex.map_or_else(|| text.parse(), |hex| i64::from_str_radix(hex, 16))
                .map_err(|_| format!("invalid integer '{text}'"))?
        }
    };
    let bits = match int_type {
        IntType::U8 => 8,
        IntType::U16be | IntType::U16le => 16,
        IntType::U32be | IntType::U32le => 32,
    };
    if n < -(1i64 << (bits - 1)) || n >= 1i64 << bits {
        return Err(format!("{n} does not fit in {bits} bits"));
    }
    // In range, so truncation keeps the value or its two's complement.
    Ok(match int_type {
        IntType::U8 => vec![n as u8],
        IntType::U16be => (n as u16).to_be_bytes().to_vec(),
        IntType::U16le => (n as u16).to_le_bytes().to_vec(),
        IntType::U32be => (n as u32).to_be_bytes().to_vec(),
        IntType::U32le => (n as u32).to_le_bytes().to_vec(),
    })
}

/// Assembles `blocks` and attaches `checksum` over all of them.
pub fn build(blocks: &[Block], checksum: Option<Checksum>) -> Result<Packet, PacketError> {
    let mut bytes = Vec::new();
    let mut spans = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let part = block.bytes().map_err(|message| PacketError {
            block: index,
            message,
        })?;
        spans.push(Span {
            name: block.name(),
            offset: bytes.len(),
            len: part.len(),
        });
        bytes.extend(part);
    }
    attach(&mut bytes, &mut spans, checksum);
    Ok(Packet {
        data: bytes.into(),
        spans,
    })
}

/// Appends `checksum` to `bytes` and names its position.
pub(crate) fn attach(bytes: &mut Vec<u8>, spans: &mut Vec<Span>, checksum: Option<Checksum>) {
    if let Some(checksum) = checksum {
        let value = checksum.compute(bytes);
        spans.push(Span {
            name: checksum.label().to_owned(),
            offset: bytes.len(),
            len: value.len(),
        });
        bytes.extend(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_standard_test_vectors() {
        let data = b"123456789";
        assert_eq!(sum8(data), 0xDD);
        assert_eq!(sum16(data), 0x01DD);
        assert_eq!(xor_bcc(data), 0x31);
        assert_eq!(crc16_modbus(data), 0x4B37);
        assert_eq!(crc16_ccitt(data), 0x29B1);
    }

    #[test]
    fn list_interfaces_includes_wildcard_and_loopback() {
        let ifaces = list_interfaces();
        assert!(ifaces.iter().any(|i| i.ip == "0.0.0.0"));
        assert!(ifaces.iter().any(|i| i.ip == "127.0.0.1" && i.is_loopback));
    }

    #[test]
    fn parses_windows_netsh_mtu_table() {
        let sample = r#"
       MTU  MediaSenseState      Bytes In     Bytes Out  Interface
----------  ---------------  ------------  ------------  -------------
4294967295                1             0       1260320  Loopback Pseudo-Interface 1
      1450                1         12345         67890  OVS Data Bridge
      1500                1     908976026     614324991  Wi-Fi
"#;
        let map = parse_windows_netsh_mtus(sample);
        assert_eq!(map.get("ovs data bridge"), Some(&1450));
        assert_eq!(map.get("wi-fi"), Some(&1500));
        assert_eq!(map.get("loopback pseudo-interface 1"), None);
    }
}

#[cfg(test)]
mod builder_tests {
    use super::*;

    fn blocks(json: &str) -> Vec<Block> {
        serde_json::from_str(json).unwrap()
    }

    /// The default blocks of the UI, in the JSON the UI uses.
    const UI_BLOCKS: &str = r#"[
        {"kind":"ctrl","ctrl":"02","label":"STX"},
        {"kind":"int","intType":"u16be","val":"1","label":"MsgId"},
        {"kind":"str","val":"SIG","label":"Payload"},
        {"kind":"hex","val":""},
        {"kind":"ctrl","ctrl":"etx"}
    ]"#;

    #[test]
    fn assembles_blocks_and_attaches_the_checksum_once() {
        let packet = build(&blocks(UI_BLOCKS), Some(Checksum::Crc16m)).unwrap();
        let body = [0x02, 0x00, 0x01, b'S', b'I', b'G', 0x03];
        let crc = crc16_modbus(&body);
        assert_eq!(packet.data.bytes()[..7], body);
        assert_eq!(packet.data.bytes()[7..], crc.to_le_bytes());
        let spans: Vec<_> = packet
            .spans
            .iter()
            .map(|s| (s.name.as_str(), s.offset, s.len))
            .collect();
        assert_eq!(
            spans,
            [
                ("STX", 0, 1),
                ("MsgId", 1, 2),
                ("Payload", 3, 3),
                ("HEX", 6, 0),
                ("CTRL", 6, 1),
                ("CRC16-Modbus", 7, 2)
            ]
        );
        assert_eq!(build(&blocks(UI_BLOCKS), None).unwrap().data.bytes(), body);
    }

    #[test]
    fn integers_cover_every_width_and_order() {
        for (int_type, value, expected) in [
            ("u8", "255", vec![0xff]),
            ("u8", "-1", vec![0xff]),
            ("u16be", "0x1234", vec![0x12, 0x34]),
            ("u16le", "4660", vec![0x34, 0x12]),
            ("u32be", "4294967295", vec![0xff; 4]),
            ("u32le", "1", vec![1, 0, 0, 0]),
        ] {
            let json = format!(r#"[{{"kind":"int","intType":"{int_type}","val":"{value}"}}]"#);
            assert_eq!(build(&blocks(&json), None).unwrap().data.bytes(), expected);
        }
        let number = blocks(r#"[{"kind":"int","intType":"u8","val":7}]"#);
        assert_eq!(build(&number, None).unwrap().data.bytes(), [7]);
    }

    #[test]
    fn bad_blocks_are_reported_by_index() {
        for bad in [
            r#"{"kind":"int","intType":"u8","val":"256"}"#,
            r#"{"kind":"int","intType":"u8","val":"-129"}"#,
            r#"{"kind":"int","intType":"u8","val":"x"}"#,
            r#"{"kind":"hex","val":"abc"}"#,
            r#"{"kind":"ctrl","ctrl":"nope"}"#,
        ] {
            let json = format!(r#"[{{"kind":"str","val":"ok"}},{bad}]"#);
            assert_eq!(build(&blocks(&json), None).unwrap_err().block, 1, "{bad}");
        }
    }

    #[test]
    fn checksums_use_wire_order() {
        let data = b"123456789";
        let expected: [(&str, &[u8]); 5] = [
            ("sum8", &[0xdd]),
            ("sum16", &[0x01, 0xdd]),
            ("xor", &[0x31]),
            ("crc16m", &[0x37, 0x4b]),
            ("crc16c", &[0x29, 0xb1]),
        ];
        for (checksum, (name, bytes)) in Checksum::ALL.into_iter().zip(expected) {
            assert_eq!(serde_json::to_value(checksum).unwrap(), name);
            assert_eq!(checksum.compute(data), bytes);
        }
    }
}
