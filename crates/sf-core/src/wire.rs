//! Framing and codecs shared by the byte-oriented transports (TCP/UDP).
//!
//! Framing splits a byte stream into messages; a codec turns message bytes into a
//! [`Payload`]. They are independent so the same codec works over TCP and UDP.

use serde::{Deserialize, Serialize};

use crate::{Error, Payload, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Endian {
    Big,
    Little,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Framing {
    /// Length prefix (1/2/4 bytes) followed by that many bytes. Length excludes the prefix.
    LengthPrefixed {
        width: u8,
        endian: Endian,
        max_len: u32,
    },
    /// Messages end with a delimiter sequence (e.g. `\n`).
    Delimited { delimiter: Vec<u8>, max_len: u32 },
    /// Every message is exactly `len` bytes.
    Fixed { len: u32 },
    /// No framing: whatever was read is a message. Only for diagnostics.
    Raw,
}

impl Framing {
    pub fn newline_delimited() -> Self {
        Framing::Delimited {
            delimiter: vec![b'\n'],
            max_len: 1 << 20,
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Framing::LengthPrefixed { width, .. } if ![1, 2, 4].contains(width) => {
                Err(Error::Config(format!(
                    "length prefix width must be 1, 2 or 4, got {width}"
                )))
            }
            Framing::Delimited { delimiter, .. } if delimiter.is_empty() => {
                Err(Error::Config("delimiter must not be empty".into()))
            }
            Framing::Fixed { len: 0 } => Err(Error::Config("fixed length must be > 0".into())),
            _ => Ok(()),
        }
    }

    /// Wrap one message for the wire.
    pub fn encode(&self, body: &[u8]) -> Result<Vec<u8>> {
        self.validate()?;
        match self {
            Framing::LengthPrefixed {
                width,
                endian,
                max_len,
            } => {
                if body.len() as u64 > u64::from(*max_len) {
                    return Err(Error::Codec(format!(
                        "message of {} bytes exceeds max_len {max_len}",
                        body.len()
                    )));
                }
                let max_for_width: u64 = match width {
                    1 => 0xFF,
                    2 => 0xFFFF,
                    _ => u64::from(u32::MAX),
                };
                if body.len() as u64 > max_for_width {
                    return Err(Error::Codec(format!(
                        "message of {} bytes does not fit a {width}-byte prefix",
                        body.len()
                    )));
                }
                let n = body.len() as u32;
                let prefix: Vec<u8> = match (width, endian) {
                    (1, _) => vec![n as u8],
                    (2, Endian::Big) => (n as u16).to_be_bytes().to_vec(),
                    (2, Endian::Little) => (n as u16).to_le_bytes().to_vec(),
                    (_, Endian::Big) => n.to_be_bytes().to_vec(),
                    (_, Endian::Little) => n.to_le_bytes().to_vec(),
                };
                Ok([prefix.as_slice(), body].concat())
            }
            Framing::Delimited { delimiter, max_len } => {
                if body.len() as u64 > u64::from(*max_len) {
                    return Err(Error::Codec(format!("message exceeds max_len {max_len}")));
                }
                if find(body, delimiter).is_some() {
                    return Err(Error::Codec("message body contains the delimiter".into()));
                }
                Ok([body, delimiter.as_slice()].concat())
            }
            Framing::Fixed { len } => {
                if body.len() != *len as usize {
                    return Err(Error::Codec(format!(
                        "fixed framing needs exactly {len} bytes, got {}",
                        body.len()
                    )));
                }
                Ok(body.to_vec())
            }
            Framing::Raw => Ok(body.to_vec()),
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Incremental frame extractor: feed bytes, pop whole messages. Never panics on bad input;
/// oversize frames are errors so a hostile peer cannot make us buffer without bound.
#[derive(Debug)]
pub struct Deframer {
    framing: Framing,
    buf: Vec<u8>,
}

impl Deframer {
    pub fn new(framing: Framing) -> Result<Self> {
        framing.validate()?;
        Ok(Self {
            framing,
            buf: Vec::new(),
        })
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Next complete message, `Ok(None)` if more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>> {
        match &self.framing {
            Framing::Raw => Ok(if self.buf.is_empty() {
                None
            } else {
                Some(std::mem::take(&mut self.buf))
            }),
            Framing::Fixed { len } => {
                let len = *len as usize;
                if self.buf.len() < len {
                    return Ok(None);
                }
                Ok(Some(self.buf.drain(..len).collect()))
            }
            Framing::Delimited { delimiter, max_len } => {
                if let Some(pos) = find(&self.buf, delimiter) {
                    if pos as u64 > u64::from(*max_len) {
                        return Err(Error::Codec(format!("frame exceeds max_len {max_len}")));
                    }
                    let frame: Vec<u8> = self.buf.drain(..pos).collect();
                    self.buf.drain(..delimiter.len());
                    Ok(Some(frame))
                } else if self.buf.len() as u64 > u64::from(*max_len) + delimiter.len() as u64 {
                    Err(Error::Codec(format!(
                        "no delimiter within max_len {max_len}"
                    )))
                } else {
                    Ok(None)
                }
            }
            Framing::LengthPrefixed {
                width,
                endian,
                max_len,
            } => {
                let w = *width as usize;
                if self.buf.len() < w {
                    return Ok(None);
                }
                let b = &self.buf;
                let n = match (w, endian) {
                    (1, _) => u32::from(b[0]),
                    (2, Endian::Big) => u32::from(u16::from_be_bytes([b[0], b[1]])),
                    (2, Endian::Little) => u32::from(u16::from_le_bytes([b[0], b[1]])),
                    (_, Endian::Big) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                    (_, Endian::Little) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                };
                if n > *max_len {
                    return Err(Error::Codec(format!(
                        "frame length {n} exceeds max_len {max_len}"
                    )));
                }
                if self.buf.len() < w + n as usize {
                    return Ok(None);
                }
                self.buf.drain(..w);
                Ok(Some(self.buf.drain(..n as usize).collect()))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    /// Keep bytes as they are.
    Raw,
    /// One UTF-8 JSON document per message, surfaced as a structured payload.
    Json,
}

impl Codec {
    pub fn decode(&self, frame: Vec<u8>) -> Result<Payload> {
        match self {
            Codec::Raw => Ok(Payload::Bytes(frame)),
            Codec::Json => serde_json::from_slice(&frame)
                .map(Payload::Structured)
                .map_err(|e| Error::Codec(format!("invalid JSON message: {e}"))),
        }
    }

    pub fn encode(&self, payload: &Payload) -> Result<Vec<u8>> {
        match (self, payload) {
            (Codec::Raw, Payload::Bytes(b)) => Ok(b.clone()),
            (Codec::Json, Payload::Structured(v)) => {
                serde_json::to_vec(v).map_err(|e| Error::Codec(e.to_string()))
            }
            (Codec::Raw, Payload::Structured(_)) => {
                Err(Error::Codec("raw codec needs a bytes payload".into()))
            }
            (Codec::Json, Payload::Bytes(_)) => {
                Err(Error::Codec("json codec needs a structured payload".into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lp(width: u8, endian: Endian) -> Framing {
        Framing::LengthPrefixed {
            width,
            endian,
            max_len: 1024,
        }
    }

    #[test]
    fn length_prefixed_roundtrip_with_split_reads() {
        for (w, e) in [
            (1, Endian::Big),
            (2, Endian::Big),
            (2, Endian::Little),
            (4, Endian::Big),
            (4, Endian::Little),
        ] {
            let f = lp(w, e);
            let wire = [
                f.encode(b"hello").unwrap(),
                f.encode(b"").unwrap(),
                f.encode(b"world!").unwrap(),
            ]
            .concat();
            let mut d = Deframer::new(f).unwrap();
            let mut out = Vec::new();
            for byte in &wire {
                d.push(std::slice::from_ref(byte));
                while let Some(m) = d.next_frame().unwrap() {
                    out.push(m);
                }
            }
            assert_eq!(
                out,
                vec![b"hello".to_vec(), vec![], b"world!".to_vec()],
                "width {w} {e:?}"
            );
        }
    }

    #[test]
    fn oversize_length_is_rejected_not_buffered() {
        let mut d = Deframer::new(lp(4, Endian::Big)).unwrap();
        d.push(&u32::MAX.to_be_bytes());
        assert!(d.next_frame().is_err());
    }

    #[test]
    fn delimited_and_fixed() {
        let mut d = Deframer::new(Framing::newline_delimited()).unwrap();
        d.push(b"a\nb");
        assert_eq!(d.next_frame().unwrap(), Some(b"a".to_vec()));
        assert_eq!(d.next_frame().unwrap(), None);
        d.push(b"\n");
        assert_eq!(d.next_frame().unwrap(), Some(b"b".to_vec()));
        assert!(Framing::newline_delimited().encode(b"x\ny").is_err());

        let mut d = Deframer::new(Framing::Fixed { len: 3 }).unwrap();
        d.push(b"abcde");
        assert_eq!(d.next_frame().unwrap(), Some(b"abc".to_vec()));
        assert_eq!(d.next_frame().unwrap(), None);
    }

    #[test]
    fn delimited_without_delimiter_is_bounded() {
        let mut d = Deframer::new(Framing::Delimited {
            delimiter: vec![b'\n'],
            max_len: 8,
        })
        .unwrap();
        d.push(&[b'x'; 64]);
        assert!(d.next_frame().is_err());
    }

    #[test]
    fn invalid_framing_rejected() {
        assert!(lp(3, Endian::Big).validate().is_err());
        assert!(Framing::Fixed { len: 0 }.validate().is_err());
        assert!(Framing::Delimited {
            delimiter: vec![],
            max_len: 1
        }
        .validate()
        .is_err());
        assert!(lp(1, Endian::Big).encode(&[0u8; 300]).is_err());
    }

    #[test]
    fn json_codec() {
        let p = Codec::Json.decode(br#"{"a":1}"#.to_vec()).unwrap();
        assert_eq!(Codec::Json.encode(&p).unwrap(), br#"{"a":1}"#);
        assert!(Codec::Json.decode(b"not json".to_vec()).is_err());
        assert!(Codec::Raw.encode(&p).is_err());
    }
}
