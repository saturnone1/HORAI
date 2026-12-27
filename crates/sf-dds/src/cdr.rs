//! Standard OMG CDR (XCDR1, CDR_LE / CDR_BE) dynamic JSON serializer and deserializer
//! driven by [`DdsXmlSchema`] type definitions.

use serde_json::{Map, Value};
use sf_core::{Error, Result};

use crate::xml_schema::{DdsXmlSchema, MemberDef, StructDef};

/// Standard OMG CDR_LE encapsulation header (4 bytes).
pub const CDR_LE_HEADER: [u8; 4] = [0x00, 0x01, 0x00, 0x00];

/// Encodes a JSON value into standard OMG CDR_LE payload bytes (WITHOUT the 4-byte
/// encapsulation header, since RustDDS writes the RepresentationIdentifier header itself).
pub fn encode_cdr_le(schema: &DdsXmlSchema, type_name: &str, value: &Value) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(64);
    if let Some(st) = schema.resolve_struct(type_name) {
        encode_struct(schema, st, value, &mut buf)?;
    } else {
        // Schema-less fallback: encode canonical JSON as a standard CDR string.
        encode_string(&value.to_string(), &mut buf);
    }
    Ok(buf)
}

/// Decodes OMG CDR payload bytes (WITHOUT the 4-byte encapsulation header) into JSON.
pub fn decode_cdr(
    schema: &DdsXmlSchema,
    type_name: &str,
    bytes: &[u8],
    little_endian: bool,
) -> Result<Value> {
    let mut cursor = Cursor {
        bytes,
        pos: 0,
        le: little_endian,
    };
    if let Some(st) = schema.resolve_struct(type_name) {
        decode_struct(schema, st, &mut cursor)
    } else {
        let s = cursor.read_string()?;
        Ok(serde_json::from_str(&s).unwrap_or(Value::String(s)))
    }
}

fn align(buf: &mut Vec<u8>, n: usize) {
    let rem = buf.len() % n;
    if rem != 0 {
        buf.resize(buf.len() + (n - rem), 0);
    }
}

fn encode_string(s: &str, buf: &mut Vec<u8>) {
    align(buf, 4);
    let len = (s.len() + 1) as u32;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn encode_struct(
    schema: &DdsXmlSchema,
    st: &StructDef,
    value: &Value,
    buf: &mut Vec<u8>,
) -> Result<()> {
    let obj = value.as_object();
    for m in &st.members {
        let field_val = obj.and_then(|o| o.get(&m.name));
        encode_member(schema, m, field_val, buf)?;
    }
    Ok(())
}

fn encode_member(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    val: Option<&Value>,
    buf: &mut Vec<u8>,
) -> Result<()> {
    if m.is_sequence {
        let items = val.and_then(Value::as_array);
        align(buf, 4);
        let count = items.map_or(0, Vec::len) as u32;
        buf.extend_from_slice(&count.to_le_bytes());
        if let Some(arr) = items {
            for item in arr {
                encode_scalar(schema, m, Some(item), buf)?;
            }
        }
        return Ok(());
    }
    if let Some(n) = m.array_len {
        let items = val.and_then(Value::as_array);
        for i in 0..n {
            let item = items.and_then(|a| a.get(i));
            encode_scalar(schema, m, item, buf)?;
        }
        return Ok(());
    }
    encode_scalar(schema, m, val, buf)
}

fn encode_scalar(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    val: Option<&Value>,
    buf: &mut Vec<u8>,
) -> Result<()> {
    match m.kind.as_str() {
        "boolean" => {
            let b = val.and_then(Value::as_bool).unwrap_or(false);
            buf.push(u8::from(b));
        }
        "byte" | "octet" | "uint8" | "char8" | "char" => {
            let n = val.and_then(Value::as_u64).unwrap_or(0) as u8;
            buf.push(n);
        }
        "int8" => {
            let n = val.and_then(Value::as_i64).unwrap_or(0) as i8;
            buf.push(n as u8);
        }
        "int16" | "short" => {
            align(buf, 2);
            let n = val.and_then(Value::as_i64).unwrap_or(0) as i16;
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "uint16" | "unsigned short" => {
            align(buf, 2);
            let n = val.and_then(Value::as_u64).unwrap_or(0) as u16;
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "int32" | "long" => {
            align(buf, 4);
            let n = val.and_then(Value::as_i64).unwrap_or(0) as i32;
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "uint32" | "unsigned long" => {
            align(buf, 4);
            let n = val.and_then(Value::as_u64).unwrap_or(0) as u32;
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "int64" | "long long" => {
            align(buf, 8);
            let n = val.and_then(Value::as_i64).unwrap_or(0);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "uint64" | "unsigned long long" => {
            align(buf, 8);
            let n = val.and_then(Value::as_u64).unwrap_or(0);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        "float32" | "float" => {
            align(buf, 4);
            let f = val.and_then(Value::as_f64).unwrap_or(0.0) as f32;
            buf.extend_from_slice(&f.to_le_bytes());
        }
        "float64" | "double" => {
            align(buf, 8);
            let f = val.and_then(Value::as_f64).unwrap_or(0.0);
            buf.extend_from_slice(&f.to_le_bytes());
        }
        "string" => {
            let s = val.and_then(Value::as_str).unwrap_or("");
            encode_string(s, buf);
        }
        "nonBasic" => {
            let target = m.non_basic.as_deref().unwrap_or("");
            if let Some(en) = schema.resolve_enum(target) {
                align(buf, 4);
                let num = match val {
                    Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
                    Some(Value::String(s)) => en
                        .values
                        .iter()
                        .find(|(k, _)| k == s)
                        .map_or(0, |(_, v)| *v),
                    _ => en.values.first().map_or(0, |(_, v)| *v),
                };
                buf.extend_from_slice(&num.to_le_bytes());
            } else if let Some(st) = schema.resolve_struct(target) {
                let empty = Value::Object(Map::new());
                encode_struct(schema, st, val.unwrap_or(&empty), buf)?;
            } else {
                encode_string(&val.map_or_else(String::new, Value::to_string), buf);
            }
        }
        _ => {
            let s = val.and_then(Value::as_str).unwrap_or("");
            encode_string(s, buf);
        }
    }
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> Cursor<'a> {
    fn align(&mut self, n: usize) {
        let rem = self.pos % n;
        if rem != 0 {
            self.pos = (self.pos + (n - rem)).min(self.bytes.len());
        }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        if self.pos + N > self.bytes.len() {
            return Err(Error::Codec("CDR truncated".into()));
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.bytes[self.pos..self.pos + N]);
        self.pos += N;
        Ok(out)
    }

    fn read_u16(&mut self) -> Result<u16> {
        self.align(2);
        let b = self.take::<2>()?;
        Ok(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn read_i16(&mut self) -> Result<i16> {
        self.align(2);
        let b = self.take::<2>()?;
        Ok(if self.le {
            i16::from_le_bytes(b)
        } else {
            i16::from_be_bytes(b)
        })
    }

    fn read_u32(&mut self) -> Result<u32> {
        self.align(4);
        let b = self.take::<4>()?;
        Ok(if self.le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    fn read_i32(&mut self) -> Result<i32> {
        self.align(4);
        let b = self.take::<4>()?;
        Ok(if self.le {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    }

    fn read_u64(&mut self) -> Result<u64> {
        self.align(8);
        let b = self.take::<8>()?;
        Ok(if self.le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }

    fn read_i64(&mut self) -> Result<i64> {
        self.align(8);
        let b = self.take::<8>()?;
        Ok(if self.le {
            i64::from_le_bytes(b)
        } else {
            i64::from_be_bytes(b)
        })
    }

    fn read_f32(&mut self) -> Result<f32> {
        self.align(4);
        let b = self.take::<4>()?;
        Ok(if self.le {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        })
    }

    fn read_f64(&mut self) -> Result<f64> {
        self.align(8);
        let b = self.take::<8>()?;
        Ok(if self.le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }

    fn read_string(&mut self) -> Result<String> {
        let len = self.read_u32()? as usize;
        if self.pos + len > self.bytes.len() {
            return Err(Error::Codec("CDR string truncated".into()));
        }
        let slice = &self.bytes[self.pos..self.pos + len];
        self.pos += len;
        let trimmed = slice.strip_suffix(&[0]).unwrap_or(slice);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

fn decode_struct(schema: &DdsXmlSchema, st: &StructDef, c: &mut Cursor<'_>) -> Result<Value> {
    let mut map = Map::new();
    for m in &st.members {
        let v = decode_member(schema, m, c)?;
        map.insert(m.name.clone(), v);
    }
    Ok(Value::Object(map))
}

fn decode_member(schema: &DdsXmlSchema, m: &MemberDef, c: &mut Cursor<'_>) -> Result<Value> {
    if m.is_sequence {
        let count = c.read_u32()? as usize;
        let mut arr = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            arr.push(decode_scalar(schema, m, c)?);
        }
        return Ok(Value::Array(arr));
    }
    if let Some(n) = m.array_len {
        let mut arr = Vec::with_capacity(n);
        for _ in 0..n {
            arr.push(decode_scalar(schema, m, c)?);
        }
        return Ok(Value::Array(arr));
    }
    decode_scalar(schema, m, c)
}

fn decode_scalar(schema: &DdsXmlSchema, m: &MemberDef, c: &mut Cursor<'_>) -> Result<Value> {
    Ok(match m.kind.as_str() {
        "boolean" => Value::Bool(c.take::<1>()?[0] != 0),
        "byte" | "octet" | "uint8" | "char8" | "char" => Value::from(c.take::<1>()?[0]),
        "int8" => Value::from(c.take::<1>()?[0] as i8),
        "int16" | "short" => Value::from(c.read_i16()?),
        "uint16" | "unsigned short" => Value::from(c.read_u16()?),
        "int32" | "long" => Value::from(c.read_i32()?),
        "uint32" | "unsigned long" => Value::from(c.read_u32()?),
        "int64" | "long long" => Value::from(c.read_i64()?),
        "uint64" | "unsigned long long" => Value::from(c.read_u64()?),
        "float32" | "float" => Value::from(c.read_f32()?),
        "float64" | "double" => Value::from(c.read_f64()?),
        "string" => Value::String(c.read_string()?),
        "nonBasic" => {
            let target = m.non_basic.as_deref().unwrap_or("");
            if let Some(en) = schema.resolve_enum(target) {
                let raw = c.read_i32()?;
                match en.values.iter().find(|(_, v)| *v == raw) {
                    Some((name, _)) => Value::String(name.clone()),
                    None => Value::from(raw),
                }
            } else if let Some(st) = schema.resolve_struct(target) {
                decode_struct(schema, st, c)?
            } else {
                Value::String(c.read_string()?)
            }
        }
        _ => Value::String(c.read_string()?),
    })
}
