//! Standard OMG CDR (XCDR1, CDR_LE / CDR_BE) dynamic JSON serializer and deserializer
//! driven by [`DdsXmlSchema`] type definitions.

use serde_json::{Map, Value};
use sf_core::{Error, Result};

use crate::xml_schema::{DdsXmlSchema, MemberDef, StructDef};

/// Deepest struct nesting accepted. A schema that passes validation cannot nest endlessly,
/// but this keeps the stack safe for any schema built by hand.
const MAX_DEPTH: usize = 32;
/// Largest sequence of elements that take no bytes on the wire (empty structs).
const MAX_EMPTY_ELEMENTS: usize = 65_536;

fn too_deep() -> Error {
    Error::Codec("type nesting is too deep (recursive type?)".into())
}

/// Standard OMG CDR_LE encapsulation header (4 bytes).
pub const CDR_LE_HEADER: [u8; 4] = [0x00, 0x01, 0x00, 0x00];

/// Encodes a JSON value into standard OMG CDR_LE payload bytes (WITHOUT the 4-byte
/// encapsulation header, since RustDDS writes the RepresentationIdentifier header itself).
pub fn encode_cdr_le(schema: &DdsXmlSchema, type_name: &str, value: &Value) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(64);
    if let Some(st) = schema.resolve_struct(type_name) {
        encode_struct(schema, st, value, &mut buf, 0)?;
    } else {
        // Schema-less fallback: encode canonical JSON as a standard CDR string.
        encode_string(&value.to_string(), &mut buf);
    }
    Ok(buf)
}

/// Tells which field of `value` does not fit the type, instead of sending something else.
/// Missing fields are fine: they get zero, an empty string or the first name of an enum.
pub fn check_value(schema: &DdsXmlSchema, type_name: &str, value: &Value) -> Result<()> {
    match schema.resolve_struct(type_name) {
        Some(st) => check_struct(schema, st, value, "", 0),
        None => Err(Error::Codec(format!("type '{type_name}' is not defined"))),
    }
}

fn check_struct(
    schema: &DdsXmlSchema,
    st: &StructDef,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<()> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    let Some(fields) = value.as_object() else {
        let what = if path.is_empty() { "the sample" } else { path };
        return Err(Error::Codec(format!(
            "{what} must have the fields of '{}'",
            st.name
        )));
    };
    let at = |name: &str| {
        if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}.{name}")
        }
    };
    if let Some(name) = fields
        .keys()
        .find(|name| !st.members.iter().any(|m| m.name == **name))
    {
        return Err(Error::Codec(format!(
            "'{}' has no field '{}'",
            st.name,
            at(name)
        )));
    }
    for m in &st.members {
        let Some(value) = fields.get(&m.name) else {
            continue;
        };
        let path = at(&m.name);
        if !m.is_sequence && m.array_len.is_none() {
            check_scalar(schema, m, value, &path, depth)?;
            continue;
        }
        let Some(items) = value.as_array() else {
            return Err(Error::Codec(format!("{path} must be a list")));
        };
        if let Some(size) = m.array_len.filter(|size| items.len() > *size) {
            return Err(Error::Codec(format!("{path} has room for {size} values")));
        }
        for (i, item) in items.iter().enumerate() {
            check_scalar(schema, m, item, &format!("{path}[{i}]"), depth)?;
        }
    }
    Ok(())
}

fn check_scalar(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<()> {
    let expected = |what: &str| Err(Error::Codec(format!("{path} must be {what}")));
    let (min, max) = match m.kind.as_str() {
        "boolean" if value.is_boolean() => return Ok(()),
        "boolean" => return expected("true or false"),
        "float32" | "float" | "float64" | "double" if value.is_number() => return Ok(()),
        "float32" | "float" | "float64" | "double" => return expected("a number"),
        "byte" | "octet" | "uint8" | "char8" | "char" => (0, i128::from(u8::MAX)),
        "int8" => (i128::from(i8::MIN), i128::from(i8::MAX)),
        "int16" | "short" => (i128::from(i16::MIN), i128::from(i16::MAX)),
        "uint16" | "unsigned short" => (0, i128::from(u16::MAX)),
        "int32" | "long" => (i128::from(i32::MIN), i128::from(i32::MAX)),
        "uint32" | "unsigned long" => (0, i128::from(u32::MAX)),
        "int64" | "long long" => (i128::from(i64::MIN), i128::from(i64::MAX)),
        "uint64" | "unsigned long long" => (0, i128::from(u64::MAX)),
        "nonBasic" => {
            let target = m.non_basic.as_deref().unwrap_or_default();
            if let Some(en) = schema.resolve_enum(target) {
                let known = match value {
                    Value::String(name) => en.values.iter().any(|(known, _)| known == name),
                    _ => value
                        .as_i64()
                        .is_some_and(|n| en.values.iter().any(|(_, v)| i64::from(*v) == n)),
                };
                if known {
                    return Ok(());
                }
                let names: Vec<&str> = en.values.iter().map(|(name, _)| name.as_str()).collect();
                return expected(&format!("one of {}", names.join(", ")));
            }
            return match schema.resolve_struct(target) {
                Some(st) => check_struct(schema, st, value, path, depth + 1),
                None => Err(Error::Codec(format!(
                    "{path} has type '{target}', which is not defined"
                ))),
            };
        }
        _ if value.is_string() => return Ok(()),
        _ => return expected("text"),
    };
    let number = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from));
    match number {
        Some(n) if (min..=max).contains(&n) => Ok(()),
        _ => expected(&format!("a whole number from {min} to {max}")),
    }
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
        decode_struct(schema, st, &mut cursor, 0)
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
    depth: usize,
) -> Result<()> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    let obj = value.as_object();
    for m in &st.members {
        let field_val = obj.and_then(|o| o.get(&m.name));
        encode_member(schema, m, field_val, buf, depth)?;
    }
    Ok(())
}

fn encode_member(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    val: Option<&Value>,
    buf: &mut Vec<u8>,
    depth: usize,
) -> Result<()> {
    if m.is_sequence {
        let items = val.and_then(Value::as_array);
        align(buf, 4);
        let count = items.map_or(0, Vec::len) as u32;
        buf.extend_from_slice(&count.to_le_bytes());
        if let Some(arr) = items {
            for item in arr {
                encode_scalar(schema, m, Some(item), buf, depth)?;
            }
        }
        return Ok(());
    }
    if let Some(n) = m.array_len {
        let items = val.and_then(Value::as_array);
        for i in 0..n {
            let item = items.and_then(|a| a.get(i));
            encode_scalar(schema, m, item, buf, depth)?;
        }
        return Ok(());
    }
    encode_scalar(schema, m, val, buf, depth)
}

fn encode_scalar(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    val: Option<&Value>,
    buf: &mut Vec<u8>,
    depth: usize,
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
                encode_struct(schema, st, val.unwrap_or(&empty), buf, depth + 1)?;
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

fn decode_struct(
    schema: &DdsXmlSchema,
    st: &StructDef,
    c: &mut Cursor<'_>,
    depth: usize,
) -> Result<Value> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    let mut map = Map::new();
    for m in &st.members {
        let v = decode_member(schema, m, c, depth)?;
        map.insert(m.name.clone(), v);
    }
    Ok(Value::Object(map))
}

/// Fewest bytes one element of `m` takes on the wire, with alignment padding left out.
fn min_element_size(schema: &DdsXmlSchema, m: &MemberDef, depth: usize) -> usize {
    match m.kind.as_str() {
        "boolean" | "byte" | "octet" | "uint8" | "char8" | "char" | "int8" => 1,
        "int16" | "short" | "uint16" | "unsigned short" => 2,
        "int32" | "long" | "uint32" | "unsigned long" | "float32" | "float" => 4,
        "int64" | "long long" | "uint64" | "unsigned long long" | "float64" | "double" => 8,
        "nonBasic" => {
            let target = m.non_basic.as_deref().unwrap_or("");
            if schema.resolve_enum(target).is_some() {
                4
            } else if let Some(st) = schema.resolve_struct(target) {
                if depth >= MAX_DEPTH {
                    return 0;
                }
                st.members
                    .iter()
                    .map(|inner| member_min_size(schema, inner, depth + 1))
                    .fold(0, usize::saturating_add)
            } else {
                4
            }
        }
        _ => 4,
    }
}

fn member_min_size(schema: &DdsXmlSchema, m: &MemberDef, depth: usize) -> usize {
    if m.is_sequence {
        4
    } else if let Some(n) = m.array_len {
        n.saturating_mul(min_element_size(schema, m, depth))
    } else {
        min_element_size(schema, m, depth)
    }
}

/// Rejects a count that the rest of the input cannot hold, before anything is allocated.
fn check_count(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    count: usize,
    c: &Cursor<'_>,
    depth: usize,
) -> Result<()> {
    let each = min_element_size(schema, m, depth);
    let left = c.bytes.len().saturating_sub(c.pos);
    let fits = if each == 0 {
        count <= MAX_EMPTY_ELEMENTS
    } else {
        count.saturating_mul(each) <= left
    };
    if fits {
        Ok(())
    } else {
        Err(Error::Codec(format!(
            "CDR collection of {count} elements does not fit the {left} bytes left"
        )))
    }
}

fn decode_member(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    c: &mut Cursor<'_>,
    depth: usize,
) -> Result<Value> {
    if m.is_sequence {
        let count = c.read_u32()? as usize;
        check_count(schema, m, count, c, depth)?;
        let mut arr = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            arr.push(decode_scalar(schema, m, c, depth)?);
        }
        return Ok(Value::Array(arr));
    }
    if let Some(n) = m.array_len {
        check_count(schema, m, n, c, depth)?;
        let mut arr = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            arr.push(decode_scalar(schema, m, c, depth)?);
        }
        return Ok(Value::Array(arr));
    }
    decode_scalar(schema, m, c, depth)
}

fn decode_scalar(
    schema: &DdsXmlSchema,
    m: &MemberDef,
    c: &mut Cursor<'_>,
    depth: usize,
) -> Result<Value> {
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
                decode_struct(schema, st, c, depth + 1)?
            } else {
                Value::String(c.read_string()?)
            }
        }
        _ => Value::String(c.read_string()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema(xml: &str) -> DdsXmlSchema {
        DdsXmlSchema::parse_str(xml).unwrap()
    }

    #[test]
    fn a_struct_that_contains_itself_is_refused_without_overflowing_the_stack() {
        for (xml, root) in [
            (
                r#"<dds><types><struct name="A"><member name="x" type="nonBasic" nonBasicTypeName="A"/></struct></types></dds>"#,
                "A",
            ),
            (
                r#"<dds><types>
                <struct name="A"><member name="b" type="nonBasic" nonBasicTypeName="B"/></struct>
                <struct name="B"><member name="a" type="nonBasic" nonBasicTypeName="A"/></struct>
            </types></dds>"#,
                "A",
            ),
        ] {
            let schema = schema(xml);
            let error = schema.validate_type(root).unwrap_err().to_string();
            assert!(error.contains("contains itself"), "{error}");
            // Even if nobody validated, the codec stops at its depth limit.
            assert!(encode_cdr_le(&schema, root, &json!({})).is_err());
            assert!(decode_cdr(&schema, root, &[0; 4096], true).is_err());
        }
        // A type that is only mentioned elsewhere in the file is not in the way.
        let ok = schema(
            r#"<dds><types><struct name="Ok"><member name="v" type="int32"/></struct>
            <struct name="Loop"><member name="a" type="nonBasic" nonBasicTypeName="Loop"/></struct></types></dds>"#,
        );
        ok.validate_type("Ok").unwrap();
    }

    #[test]
    fn a_sequence_may_refer_back_and_nesting_is_still_bounded() {
        let xml = r#"<dds><types><struct name="T">
            <member name="kids" type="nonBasic" nonBasicTypeName="T" sequenceMaxLength="4"/>
        </struct></types></dds>"#;
        let schema = schema(xml);
        // Empty sequence: fine. Deeply nested data: an error, not a stack overflow.
        let flat = encode_cdr_le(&schema, "T", &json!({})).unwrap();
        assert_eq!(
            decode_cdr(&schema, "T", &flat, true).unwrap(),
            json!({"kids": []})
        );
        let mut deep = json!({});
        for _ in 0..200 {
            deep = json!({"kids": [deep]});
        }
        assert!(encode_cdr_le(&schema, "T", &deep).is_err());
        let mut bytes = Vec::new();
        for _ in 0..200 {
            bytes.extend_from_slice(&1u32.to_le_bytes());
        }
        assert!(decode_cdr(&schema, "T", &bytes, true).is_err());
    }

    #[test]
    fn a_huge_sequence_count_is_refused_before_anything_is_allocated() {
        let schema = schema(
            r#"<dds><types>
                <struct name="Empty"/>
                <struct name="Bytes"><member name="xs" type="uint8" sequenceMaxLength="8"/></struct>
                <struct name="Longs"><member name="xs" type="int64" sequenceMaxLength="8"/></struct>
                <struct name="Empties"><member name="xs" type="nonBasic" nonBasicTypeName="Empty" sequenceMaxLength="8"/></struct>
                <struct name="Names"><member name="xs" type="string" sequenceMaxLength="8"/></struct>
                <struct name="Arr"><member name="xs" type="uint8" arrayDimensions="4000000000"/></struct>
            </types></dds>"#,
        );
        let huge = 0xFFFF_FFFFu32.to_le_bytes();
        for ty in ["Bytes", "Longs", "Empties", "Names"] {
            let error = decode_cdr(&schema, ty, &huge, true)
                .unwrap_err()
                .to_string();
            assert!(error.contains("does not fit"), "{ty}: {error}");
        }
        assert!(decode_cdr(&schema, "Arr", &[0; 8], true).is_err());
        // A count the input can hold still decodes.
        let mut ok = 2u32.to_le_bytes().to_vec();
        ok.extend_from_slice(&[7, 9]);
        assert_eq!(
            decode_cdr(&schema, "Bytes", &ok, true).unwrap(),
            json!({"xs": [7, 9]})
        );
        let mut empties = 3u32.to_le_bytes().to_vec();
        empties.extend_from_slice(&[]);
        assert_eq!(
            decode_cdr(&schema, "Empties", &empties, true).unwrap(),
            json!({"xs": [{}, {}, {}]})
        );
    }
}
