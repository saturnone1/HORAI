//! Splits a frame into a tree of named fields with byte ranges.
//!
//! The transports hand over payloads, not captured packets. IP, TCP and UDP headers are
//! therefore reconstructed from the known addresses and marked `synthetic`; their TTL, flags and
//! checksums are placeholders and must not be read as evidence of what was on the wire.

use crate::{
    frame::{Direction, Frame},
    Data,
};
use serde::Serialize;
use sf_core::TransportKind;
use std::net::{IpAddr, SocketAddr};

const MAX_VALUE_CHARS: usize = 200;
/// JSON fields listed for one payload; the bytes are always complete.
const MAX_JSON_FIELDS: usize = 2000;
/// Largest payload that fits one unfragmented Ethernet frame over IPv4/UDP.
const SAFE_UDP_PAYLOAD: usize = 1472;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Range {
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub name: String,
    pub value: Option<String>,
    /// Position in [`Dissection::data`]; absent for facts that are not bytes.
    pub range: Option<Range>,
    /// The bytes were reconstructed, not observed.
    pub synthetic: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PayloadKind {
    Empty,
    /// Built from blocks or carrying an attached checksum.
    Packet,
    Json,
    Text,
    Binary,
}

#[derive(Debug, Clone, Serialize)]
pub struct Dissection {
    pub seq: u64,
    /// Some bytes in `data` were reconstructed; see [`Node::synthetic`].
    pub synthetic: bool,
    pub notes: Vec<&'static str>,
    pub payload_kind: PayloadKind,
    pub payload: Range,
    /// Synthetic headers, if any, followed by the exact payload.
    #[serde(flatten)]
    pub data: Data,
    pub layers: Vec<Node>,
}

impl Node {
    fn new(name: impl Into<String>, value: Option<String>, range: Option<Range>) -> Self {
        Self {
            name: name.into(),
            value: value.map(shorten),
            range,
            synthetic: false,
            children: vec![],
        }
    }

    fn fact(name: &str, value: impl ToString) -> Self {
        Self::new(name, Some(value.to_string()), None)
    }

    fn header(name: &str, value: impl ToString, offset: usize, len: usize) -> Self {
        Self {
            synthetic: true,
            ..Self::new(name, Some(value.to_string()), Some(Range { offset, len }))
        }
    }

    fn with(mut self, children: Vec<Node>) -> Self {
        self.children = children;
        self
    }
}

fn shorten(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(MAX_VALUE_CHARS) {
        text.truncate(end);
        text.push('…');
    }
    text
}

pub fn dissect(frame: &Frame) -> Dissection {
    let payload = frame.data.bytes();
    let mut bytes = Vec::new();
    let mut headers = Vec::new();
    let mut notes = Vec::new();
    if let (Some(src), Some(dst)) = (frame.src, frame.dst) {
        headers = network_headers(frame, src, dst, &mut bytes);
    }
    let synthetic = !headers.is_empty();
    if synthetic {
        notes
            .push("IP와 TCP/UDP는 합성 헤더입니다. 주소·포트·길이 외의 값은 실제 패킷이 아닙니다.");
    }
    if frame.framing.is_some() {
        notes.push("프레이밍 바이트(구분자·길이 헤더)는 포함하지 않습니다.");
    }
    if frame.transport == TransportKind::Dds {
        notes.push("페이로드는 전송된 CDR이 아니라 해석된 JSON입니다.");
    }

    let base = bytes.len();
    bytes.extend_from_slice(payload);
    let range = Range {
        offset: base,
        len: payload.len(),
    };
    let (payload_kind, fields) = payload_fields(frame, base);

    let direction = match frame.dir {
        Direction::Tx => "tx",
        Direction::Rx => "rx",
        Direction::Err => "err",
    };
    let mut facts = vec![
        Node::fact("Direction", direction),
        Node::fact("Time (Unix ms)", frame.millis),
        Node::fact("Peer", &frame.peer),
    ];
    if let Some(adapter) = frame.adapter {
        facts.push(Node::fact("Adapter", adapter));
    }
    if let Some(framing) = frame.framing {
        facts.push(Node::fact(
            "Framing",
            format!("{framing:?}").to_ascii_uppercase(),
        ));
    }
    if let Some(reason) = &frame.reason {
        facts.push(Node::fact("Rejected", reason));
    }
    let mut layers = vec![Node::new(
        "Frame",
        Some(format!("#{}, payload {} bytes", frame.seq, payload.len())),
        Some(Range {
            offset: 0,
            len: bytes.len(),
        }),
    )
    .with(facts)];
    layers[0].synthetic = synthetic;
    layers.extend(headers);
    layers.push(
        Node::new(
            "Payload",
            Some(format!("{} bytes", payload.len())),
            Some(range),
        )
        .with(fields),
    );
    Dissection {
        seq: frame.seq,
        synthetic,
        notes,
        payload_kind,
        payload: range,
        data: bytes.into(),
        layers,
    }
}

/// Writes IP and TCP/UDP headers to `out` and describes them. Mixed address families have no
/// common header and yield nothing.
fn network_headers(
    frame: &Frame,
    src: SocketAddr,
    dst: SocketAddr,
    out: &mut Vec<u8>,
) -> Vec<Node> {
    let udp = match frame.transport {
        TransportKind::Tcp => false,
        TransportKind::Udp => true,
        TransportKind::Dds | TransportKind::Hla => return vec![],
    };
    let size = frame.data.bytes().len();
    let l4_len = if udp { 8 } else { 20 };
    // A TCP message may exceed one IP packet; the length fields then stay at their maximum.
    let clamp = |n: usize| u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes();
    let protocol = if udp { 17 } else { 6 };
    let protocol_name = if udp { "UDP" } else { "TCP" };
    let ip = match (src.ip(), dst.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            let total = clamp(20 + l4_len + size);
            out.extend([0x45, 0, total[0], total[1], 0, 0, 0, 0, 64, protocol, 0, 0]);
            out.extend(s.octets());
            out.extend(d.octets());
            Node::header("Endpoint", format!("IPv4 {s} → {d}"), 0, 20).with(vec![
                Node::header("Total Length", u16::from_be_bytes(total), 2, 2),
                Node::header("Protocol", protocol_name, 9, 1),
                Node::header("Source IP", s, 12, 4),
                Node::header("Destination IP", d, 16, 4),
            ])
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            let length = clamp(l4_len + size);
            out.extend([0x60, 0, 0, 0, length[0], length[1], protocol, 64]);
            out.extend(s.octets());
            out.extend(d.octets());
            Node::header("Endpoint", format!("IPv6 {s} → {d}"), 0, 40).with(vec![
                Node::header("Payload Length", u16::from_be_bytes(length), 4, 2),
                Node::header("Next Header", protocol_name, 6, 1),
                Node::header("Source IP", s, 8, 16),
                Node::header("Destination IP", d, 24, 16),
            ])
        }
        _ => return vec![],
    };
    let at = out.len();
    out.extend(src.port().to_be_bytes());
    out.extend(dst.port().to_be_bytes());
    let mut fields = vec![
        Node::header("Source Port", src.port(), at, 2),
        Node::header("Destination Port", dst.port(), at + 2, 2),
    ];
    if udp {
        let length = clamp(8 + size);
        out.extend([length[0], length[1], 0, 0]);
        fields.push(Node::header(
            "Length",
            u16::from_be_bytes(length),
            at + 4,
            2,
        ));
        let fits = size <= SAFE_UDP_PAYLOAD;
        fields.push(Node::fact("Fits one 1500 byte MTU", fits));
    } else {
        // Sequence and acknowledgement 0, data offset 5, PSH+ACK, the rest 0.
        out.extend([0, 0, 0, 0, 0, 0, 0, 0, 0x50, 0x18, 0, 0, 0, 0, 0, 0]);
    }
    let summary = format!("{} → {}", src.port(), dst.port());
    vec![
        ip,
        Node::header(protocol_name, summary, at, l4_len).with(fields),
    ]
}

fn payload_fields(frame: &Frame, base: usize) -> (PayloadKind, Vec<Node>) {
    let payload = frame.data.bytes();
    if payload.is_empty() {
        return (PayloadKind::Empty, vec![]);
    }
    let whole = Some(Range {
        offset: base,
        len: payload.len(),
    });
    if !frame.spans.is_empty() {
        let nodes = frame.spans.iter().map(|span| {
            let end = (span.offset + span.len).min(payload.len());
            let bytes = &payload[span.offset.min(end)..end];
            let range = Range {
                offset: base + span.offset,
                len: span.len,
            };
            Node::new(&span.name, Some(preview_hex(bytes)), Some(range))
        });
        return (PayloadKind::Packet, nodes.collect());
    }
    let Ok(text) = std::str::from_utf8(payload) else {
        return (
            PayloadKind::Binary,
            vec![Node::new("Data", Some(preview_hex(payload)), whole)],
        );
    };
    let is_container = text.trim_start().starts_with(['{', '[']);
    if is_container && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
        let mut json = JsonFields {
            text,
            base,
            left: MAX_JSON_FIELDS,
            truncated: false,
        };
        let (_, _, mut nodes) = json.value(json.skip_space(0));
        if json.truncated {
            nodes.push(Node::fact(
                "…",
                format!("only the first {MAX_JSON_FIELDS} fields are listed"),
            ));
        }
        return (PayloadKind::Json, nodes);
    }
    if text
        .chars()
        .any(|c| c.is_control() && !"\r\n\t".contains(c))
    {
        return (
            PayloadKind::Binary,
            vec![Node::new("Data", Some(preview_hex(payload)), whole)],
        );
    }
    (
        PayloadKind::Text,
        vec![Node::new("Text", Some(text.to_owned()), whole)],
    )
}

fn preview_hex(bytes: &[u8]) -> String {
    let mut hex = crate::to_hex(&bytes[..bytes.len().min(32)]);
    if bytes.len() > 32 {
        hex.push_str(" …");
    }
    hex
}

/// Walks JSON that `serde_json` already accepted (which also bounds its nesting) to find where
/// each field is, which `serde_json` does not tell.
struct JsonFields<'a> {
    text: &'a str,
    base: usize,
    left: usize,
    truncated: bool,
}

impl JsonFields<'_> {
    fn byte(&self, at: usize) -> u8 {
        self.text.as_bytes().get(at).copied().unwrap_or(0)
    }

    fn skip_space(&self, mut at: usize) -> usize {
        while matches!(self.byte(at), b' ' | b'\t' | b'\r' | b'\n') {
            at += 1;
        }
        at
    }

    fn string_end(&self, start: usize) -> usize {
        let mut at = start + 1;
        while at < self.text.len() && self.byte(at) != b'"' {
            at += if self.byte(at) == b'\\' { 2 } else { 1 };
        }
        (at + 1).min(self.text.len())
    }

    fn decode(&self, start: usize, end: usize) -> String {
        let raw = self.text.get(start..end).unwrap_or_default();
        serde_json::from_str(raw).unwrap_or_else(|_| raw.to_owned())
    }

    /// Returns the end of the value at `at`, its text if it is a scalar, and its fields.
    fn value(&mut self, at: usize) -> (usize, Option<String>, Vec<Node>) {
        let open = self.byte(at);
        if open == b'"' {
            let end = self.string_end(at);
            return (end, Some(self.decode(at, end)), vec![]);
        }
        if open != b'{' && open != b'[' {
            let len = self.text[at..]
                .find(|c: char| ",]}".contains(c) || c.is_ascii_whitespace())
                .unwrap_or(self.text.len() - at);
            return (at + len, Some(self.text[at..at + len].to_owned()), vec![]);
        }
        let mut nodes = Vec::new();
        let mut index = 0;
        let mut at = self.skip_space(at + 1);
        while at < self.text.len() && !matches!(self.byte(at), b'}' | b']') {
            let start = at;
            let name = if open == b'{' {
                let end = self.string_end(at);
                at = self.skip_space(self.skip_space(end) + 1);
                self.decode(start, end)
            } else {
                format!("[{index}]")
            };
            // Reserve this field before its children so that parents come first.
            let listed = self.left > 0;
            self.truncated |= !listed;
            self.left = self.left.saturating_sub(1);
            let (end, value, children) = self.value(at);
            if listed {
                let range = Range {
                    offset: self.base + start,
                    len: end - start,
                };
                nodes.push(Node::new(name, value, Some(range)).with(children));
            }
            index += 1;
            at = self.skip_space(end);
            if self.byte(at) == b',' {
                at = self.skip_space(at + 1);
            }
        }
        ((at + 1).min(self.text.len()), None, nodes)
    }
}
