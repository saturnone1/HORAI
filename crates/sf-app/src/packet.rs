//! Checksum calculators and OS network interface enumeration.

use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NetInterface {
    pub name: String,
    pub ip: String,
    pub is_ipv6: bool,
    pub is_loopback: bool,
    pub is_up: bool,
}

/// Lists available host network interfaces (plus explicit 0.0.0.0 wildcard entry first).
pub fn list_interfaces() -> Vec<NetInterface> {
    let mut out = vec![NetInterface {
        name: "모든 인터페이스 (Any)".into(),
        ip: "0.0.0.0".into(),
        is_ipv6: false,
        is_loopback: false,
        is_up: true,
    }];
    let mut seen = HashSet::new();
    seen.insert("0.0.0.0".to_owned());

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
                Some(NetInterface {
                    name: iface.name,
                    ip: ip_str,
                    is_ipv6: ip.is_ipv6(),
                    is_loopback,
                    is_up: true,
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
}
