//! Pure-Rust ROS 2 / DDS `.msg` parser converting message definitions into
//! [`DdsXmlSchema`] for `dust_dds` (OMG XCDR1 `CDR_LE`/`CDR_BE`) interoperability.
//!
//! Supported syntax:
//! - `#` line comments and blank lines
//! - Primitive fields: `bool`, `byte`/`uint8`, `char`/`int8`, `int16`, `uint16`, `int32`, `uint32`,
//!   `int64`, `uint64`, `float32`, `float64`, `string`, `string<=N`, `wstring`, `wstring<=N`
//! - Unbounded & bounded sequences: `T[]`, `T[<=N]`
//! - Fixed arrays: `T[N]`
//! - Constant declarations (`type CONST=value`) are skipped without error
//! - External/nested message types (e.g. `geometry_msgs/Point`) are normalized to `::` scope names

use std::path::Path;

use sf_core::{Error, Result};

use crate::xml_schema::{DdsXmlSchema, MemberDef, SchemaFormat, StructDef};

pub fn parse_msg_str(source_name: &str, input: &str) -> Result<DdsXmlSchema> {
    let struct_name = derive_struct_name(source_name);
    let mut members = Vec::new();
    let mut warnings = Vec::new();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        // Constants look like `uint8 MODE_IDLE=0` or `string NAME="foo"`
        let mut parts = line.split_whitespace();
        let Some(type_token) = parts.next() else {
            continue;
        };
        let Some(rest_name) = parts.next() else {
            return Err(Error::Config(format!(
                "ROS .msg parse error at line {line_no}: missing field name in '{line}'"
            )));
        };
        // Skip constant declarations (`TYPE NAME=VALUE` or `TYPE NAME = VALUE`)
        if rest_name.contains('=') || parts.next().is_some_and(|p| p.starts_with('=')) {
            continue;
        }

        let (base_raw, is_sequence, array_len) = parse_msg_type_brackets(type_token, line_no)?;
        let (kind, non_basic) = map_msg_type(base_raw);
        if kind == "nonBasic" {
            if let Some(ref target) = non_basic {
                warnings.push(format!(
                    "line {line_no}: external .msg type '{target}' is referenced; ensure it is defined or use JSON mode"
                ));
            }
        }
        members.push(MemberDef {
            name: rest_name.to_owned(),
            kind,
            non_basic,
            array_len,
            is_sequence,
        });
    }

    if members.is_empty() {
        return Err(Error::Config(format!(
            "no .msg field definitions found in '{source_name}'"
        )));
    }

    let mut schema = DdsXmlSchema {
        format: SchemaFormat::Msg,
        warnings,
        ..DdsXmlSchema::default()
    };
    let def = StructDef {
        name: struct_name.clone(),
        members,
    };
    schema.structs.insert(struct_name.clone(), def);
    schema.topics.insert(struct_name.clone(), struct_name);
    Ok(schema)
}

fn derive_struct_name(source_name: &str) -> String {
    let cleaned = source_name
        .rsplit(['/', '\\', '·', ' '])
        .next()
        .unwrap_or(source_name);
    let stem = Path::new(cleaned)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        "Message".to_owned()
    } else {
        stem.to_owned()
    }
}

fn parse_msg_type_brackets(raw: &str, line_no: usize) -> Result<(&str, bool, Option<usize>)> {
    if let Some(open) = raw.find('[') {
        let base = &raw[..open];
        let close = raw.rfind(']').ok_or_else(|| {
            Error::Config(format!(
                "ROS .msg parse error at line {line_no}: unclosed '[' in '{raw}'"
            ))
        })?;
        let inner = raw[open + 1..close].trim();
        if inner.is_empty() || inner.starts_with("<=") {
            Ok((base, true, None))
        } else {
            let n = inner.parse::<usize>().map_err(|_| {
                Error::Config(format!(
                    "ROS .msg parse error at line {line_no}: invalid array length '{inner}'"
                ))
            })?;
            Ok((base, false, Some(n)))
        }
    } else {
        Ok((raw, false, None))
    }
}

fn map_msg_type(raw: &str) -> (String, Option<String>) {
    // Strip bounded string suffix `string<=64` / `wstring<=64`
    let base = raw.split("<=").next().unwrap_or(raw);
    match base {
        "bool" | "boolean" => ("boolean".into(), None),
        "byte" | "uint8" => ("uint8".into(), None),
        "char" => ("char".into(), None),
        "int8" => ("int8".into(), None),
        "int16" => ("int16".into(), None),
        "uint16" => ("uint16".into(), None),
        "int32" => ("int32".into(), None),
        "uint32" => ("uint32".into(), None),
        "int64" => ("int64".into(), None),
        "uint64" => ("uint64".into(), None),
        "float32" => ("float32".into(), None),
        "float64" => ("float64".into(), None),
        "string" => ("string".into(), None),
        "wstring" => ("wstring".into(), None),
        other => ("nonBasic".into(), Some(other.replace('/', "::"))),
    }
}
