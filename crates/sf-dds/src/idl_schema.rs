//! Pure-Rust OMG IDL (`.idl`) parser converting standard IDL type definitions into
//! [`DdsXmlSchema`] for `dust_dds` (OMG XCDR1 `CDR_LE`/`CDR_BE`) interoperability.
//!
//! Supported syntax:
//! - `module Name { ... };` (nested scopes -> `A::B::Type`)
//! - `struct Name { ... };` (nested structs/enums, multi-declarator fields, fixed arrays `T f[N]`,
//!   unbounded/bounded sequences `sequence<T>` / `sequence<T, N>`)
//! - `enum Name { A, B = 2, C };`
//! - `typedef <type> Alias [dims];`
//! - `const <type> NAME = <int>;` (usable in array dimensions & enum values)
//! - Full OMG IDL primitive set (`boolean`, `octet`, `char`, `short`/`int16`, `unsigned short`/`uint16`,
//!   `long`/`int32`, `unsigned long`/`uint32`, `long long`/`int64`, `unsigned long long`/`uint64`,
//!   `float`, `double`, `string`, `string<N>`, `wstring`, `wstring<N>`)
//! - `//` and `/* ... */` comments
//! - Standard IDL4 annotations (`@final`, `@appendable`, `@mutable`, `@key`, `@optional`, etc.):
//!   unsupported wire semantics (e.g. `@key`, `@mutable`, `@appendable`, `@optional`) are recorded
//!   explicitly in [`DdsXmlSchema::warnings`] rather than silently ignored.

use std::collections::HashMap;

use sf_core::{Error, Result};

use crate::xml_schema::{DdsXmlSchema, EnumDef, MemberDef, SchemaFormat, StructDef};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Int(i64),
    StringLit(String),
    Annotation(String),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LAngle,
    RAngle,
    Semi,
    Comma,
    Colon,
    DoubleColon,
    Equals,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

#[derive(Debug, Clone)]
struct TypeRef {
    kind: String,
    non_basic: Option<String>,
    array_len: Option<usize>,
    is_sequence: bool,
}

pub fn parse_idl_str(source_name: &str, input: &str) -> Result<DdsXmlSchema> {
    let mut warnings = Vec::new();
    let tokens = tokenize(input, &mut warnings)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        scope: Vec::new(),
        consts: HashMap::new(),
        typedefs: HashMap::new(),
        schema: DdsXmlSchema {
            format: SchemaFormat::Idl,
            ..DdsXmlSchema::default()
        },
        warnings,
    };
    parser.parse_translation_unit()?;
    parser.schema.warnings = parser.warnings;

    // Populate default topics for every top-level/defined struct (full scoped name)
    let struct_names: Vec<String> = parser
        .schema
        .structs
        .iter()
        .filter(|(k, v)| **k == v.name)
        .map(|(_, v)| v.name.clone())
        .collect();
    for sname in struct_names {
        let short = sname.rsplit("::").next().unwrap_or(&sname).to_owned();
        parser.schema.topics.entry(short).or_insert(sname);
    }

    if parser.schema.structs.is_empty() && parser.schema.enums.is_empty() {
        return Err(Error::Config(format!(
            "no IDL struct or enum definitions found in '{source_name}'"
        )));
    }
    Ok(parser.schema)
}

fn tokenize(input: &str, warnings: &mut Vec<String>) -> Result<Vec<Token>> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        // Whitespace
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
            }
            i += 1;
            continue;
        }
        // Line comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start_line = line;
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(Error::Config(format!(
                    "unterminated block comment starting at line {start_line}"
                )));
            }
            continue;
        }
        // Preprocessor line (#include, #pragma, #ifdef, #define, #endif)
        if b == b'#' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            let directive = input[start..i].trim();
            if directive.starts_with("#include") {
                warnings.push(format!(
                    "line {line}: '{directive}' is not automatically resolved; inline included types if needed"
                ));
            } else if directive.starts_with("#pragma") {
                warnings.push(format!(
                    "line {line}: preprocessor directive '{directive}' is ignored in XCDR1 mode"
                ));
            }
            continue;
        }
        // Annotation @name
        if b == b'@' {
            i += 1;
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let name = input[start..i].to_owned();
            if !name.is_empty() {
                out.push(Token {
                    kind: TokenKind::Annotation(name),
                    line,
                });
            }
            continue;
        }
        // String literal
        if b == b'"' {
            i += 1;
            let mut s = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                s.push(bytes[i] as char);
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push(Token {
                kind: TokenKind::StringLit(s),
                line,
            });
            continue;
        }
        // Char literal
        if b == b'\'' {
            i += 1;
            let ch = if i < bytes.len() && bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                bytes[i]
            } else if i < bytes.len() {
                bytes[i]
            } else {
                0
            };
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push(Token {
                kind: TokenKind::Int(i64::from(ch)),
                line,
            });
            continue;
        }
        // Number (decimal / hex / negative)
        if b.is_ascii_digit() || (b == b'-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            if b == b'-' {
                i += 1;
            }
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            let raw = &input[start..i];
            let parsed =
                if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    i64::from_str_radix(hex, 16).unwrap_or(0)
                } else {
                    raw.parse::<i64>()
                        .unwrap_or_else(|_| raw.parse::<f64>().map_or(0, |f| f as i64))
                };
            out.push(Token {
                kind: TokenKind::Int(parsed),
                line,
            });
            continue;
        }
        // Identifier
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token {
                kind: TokenKind::Ident(input[start..i].to_owned()),
                line,
            });
            continue;
        }
        // Punctuation
        let tok = match b {
            b'{' => TokenKind::LBrace,
            b'}' => TokenKind::RBrace,
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            b'[' => TokenKind::LBracket,
            b']' => TokenKind::RBracket,
            b'<' => TokenKind::LAngle,
            b'>' => TokenKind::RAngle,
            b';' => TokenKind::Semi,
            b',' => TokenKind::Comma,
            b'=' => TokenKind::Equals,
            b':' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b':' {
                    i += 1;
                    TokenKind::DoubleColon
                } else {
                    TokenKind::Colon
                }
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.push(Token { kind: tok, line });
        i += 1;
    }

    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    scope: Vec<String>,
    consts: HashMap<String, i64>,
    typedefs: HashMap<String, TypeRef>,
    schema: DdsXmlSchema,
    warnings: Vec<String>,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &TokenKind) -> bool {
        if self.peek().is_some_and(|t| &t.kind == expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &TokenKind, label: &str) -> Result<()> {
        if self.eat(expected) {
            Ok(())
        } else {
            let line = self.peek().map_or(0, |t| t.line);
            Err(Error::Config(format!(
                "IDL parse error at line {line}: expected {label}"
            )))
        }
    }

    fn expect_ident(&mut self, label: &str) -> Result<String> {
        match self.next() {
            Some(Token {
                kind: TokenKind::Ident(s),
                ..
            }) => Ok(s),
            other => {
                let line = other.map_or(0, |t| t.line);
                Err(Error::Config(format!(
                    "IDL parse error at line {line}: expected {label}"
                )))
            }
        }
    }

    fn scoped(&self, name: &str) -> String {
        if self.scope.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.scope.join("::"))
        }
    }

    fn parse_translation_unit(&mut self) -> Result<()> {
        while self.peek().is_some() {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            if self.peek().is_some_and(|t| t.kind == TokenKind::RBrace) {
                break;
            }
            self.parse_definition()?;
        }
        Ok(())
    }

    fn consume_annotations(&mut self, context: &str) -> Vec<(String, String, usize)> {
        let mut found = Vec::new();
        while let Some(Token {
            kind: TokenKind::Annotation(name),
            line,
        }) = self.peek().cloned()
        {
            self.pos += 1;
            let mut arg_text = String::new();
            if self.eat(&TokenKind::LParen) {
                let mut depth = 1usize;
                while let Some(tok) = self.next() {
                    match tok.kind {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        TokenKind::Ident(s) => {
                            if !arg_text.is_empty() {
                                arg_text.push(' ');
                            }
                            arg_text.push_str(&s);
                        }
                        TokenKind::Int(n) => {
                            if !arg_text.is_empty() {
                                arg_text.push(' ');
                            }
                            arg_text.push_str(&n.to_string());
                        }
                        TokenKind::StringLit(s) => {
                            if !arg_text.is_empty() {
                                arg_text.push(' ');
                            }
                            arg_text.push_str(&s);
                        }
                        _ => {}
                    }
                }
            }
            let lower = name.to_ascii_lowercase();
            match lower.as_str() {
                "key" => self.warnings.push(format!(
                    "line {line}: @key on {context} is not enforced yet (current RTPS engine uses No-Key topics)"
                )),
                "mutable" => self.warnings.push(format!(
                    "line {line}: @mutable on {context} is encoded as XCDR1 Final (XCDR2 Mutable/PL_CDR not supported yet)"
                )),
                "appendable" => self.warnings.push(format!(
                    "line {line}: @appendable on {context} is encoded as XCDR1 Final (XCDR2 DHEADER not supported yet)"
                )),
                "optional" => self.warnings.push(format!(
                    "line {line}: @optional on {context} is treated as a regular field in XCDR1 mode"
                )),
                "extensibility" => {
                    let upper = arg_text.to_ascii_uppercase();
                    if upper.contains("MUTABLE") || upper.contains("APPENDABLE") {
                        self.warnings.push(format!(
                            "line {line}: @extensibility({arg_text}) on {context} is encoded as XCDR1 Final"
                        ));
                    }
                }
                _ => {}
            }
            found.push((name, arg_text, line));
        }
        found
    }

    fn parse_definition(&mut self) -> Result<()> {
        let _ann = self.consume_annotations("definition");
        let kw = match self.peek() {
            Some(Token {
                kind: TokenKind::Ident(s),
                ..
            }) => s.clone(),
            Some(tok) => {
                return Err(Error::Config(format!(
                    "IDL parse error at line {}: unexpected token {:?}",
                    tok.line, tok.kind
                )));
            }
            None => return Ok(()),
        };
        let line = self.peek().map_or(0, |t| t.line);
        match kw.as_str() {
            "module" => {
                self.pos += 1;
                let name = self.expect_ident("module name")?;
                self.expect(&TokenKind::LBrace, "'{'")?;
                self.scope.push(name);
                self.parse_translation_unit()?;
                self.scope.pop();
                self.expect(&TokenKind::RBrace, "'}'")?;
                self.eat(&TokenKind::Semi);
                Ok(())
            }
            "struct" => self.parse_struct(),
            "enum" => self.parse_enum(),
            "typedef" => self.parse_typedef(),
            "const" => self.parse_const(),
            "union" | "bitmask" | "bitset" | "interface" => {
                self.pos += 1;
                let name = self.expect_ident(&format!("{kw} name")).unwrap_or_default();
                self.warnings.push(format!(
                    "line {line}: IDL '{kw} {name}' is not supported in XCDR1 dynamic codec and was skipped"
                ));
                self.skip_block_or_stmt();
                Ok(())
            }
            _ => {
                self.warnings.push(format!(
                    "line {line}: unrecognized IDL construct starting with '{kw}' was skipped"
                ));
                self.skip_block_or_stmt();
                Ok(())
            }
        }
    }

    fn skip_block_or_stmt(&mut self) {
        let mut brace_depth = 0usize;
        while let Some(tok) = self.next() {
            match tok.kind {
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => {
                    if brace_depth > 0 {
                        brace_depth -= 1;
                        if brace_depth == 0 {
                            self.eat(&TokenKind::Semi);
                            break;
                        }
                    } else {
                        break;
                    }
                }
                TokenKind::Semi if brace_depth == 0 => break,
                _ => {}
            }
        }
    }

    fn parse_struct(&mut self) -> Result<()> {
        self.pos += 1; // 'struct'
        let name = self.expect_ident("struct name")?;
        // Forward declaration: `struct Foo;`
        if self.eat(&TokenKind::Semi) {
            return Ok(());
        }
        // Optional inheritance `: Base`
        let mut base_members = Vec::new();
        if self.eat(&TokenKind::Colon) {
            let base_name = self.parse_scoped_ident()?;
            if let Some(base_def) = self.resolve_struct_in_scope(&base_name) {
                base_members = base_def.members.clone();
            } else {
                let line = self.peek().map_or(0, |t| t.line);
                self.warnings.push(format!(
                    "line {line}: base struct '{base_name}' for '{name}' was not defined earlier"
                ));
            }
        }
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut members = base_members;
        while self.peek().is_some() && !self.eat(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            let _ann = self.consume_annotations(&format!("member of {name}"));
            if self.eat(&TokenKind::RBrace) {
                break;
            }
            let base_type = self.parse_type_spec()?;
            loop {
                let mname = self.expect_ident("member name")?;
                let array_len = self.parse_array_dims()?;
                let final_array = array_len.or(base_type.array_len);
                members.push(MemberDef {
                    name: mname,
                    kind: base_type.kind.clone(),
                    non_basic: base_type.non_basic.clone(),
                    array_len: final_array,
                    is_sequence: base_type.is_sequence,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::Semi, "';'")?;
        }
        self.eat(&TokenKind::Semi);

        let fq = self.scoped(&name);
        let def = StructDef {
            name: fq.clone(),
            members,
        };
        self.schema.structs.insert(fq, def.clone());
        self.schema.structs.entry(name).or_insert(def);
        Ok(())
    }

    fn parse_enum(&mut self) -> Result<()> {
        self.pos += 1; // 'enum'
        let name = self.expect_ident("enum name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut values = Vec::new();
        let mut next_val: i32 = 0;
        while self.peek().is_some() && !self.eat(&TokenKind::RBrace) {
            let _ann = self.consume_annotations(&format!("enumerator of {name}"));
            if self.eat(&TokenKind::RBrace) {
                break;
            }
            let ename = self.expect_ident("enumerator name")?;
            let val = if self.eat(&TokenKind::Equals) {
                self.parse_int_expr()? as i32
            } else {
                next_val
            };
            next_val = val.saturating_add(1);
            values.push((ename, val));
            self.eat(&TokenKind::Comma);
        }
        self.eat(&TokenKind::Semi);

        let fq = self.scoped(&name);
        let def = EnumDef {
            name: fq.clone(),
            values,
        };
        self.schema.enums.insert(fq, def.clone());
        self.schema.enums.entry(name).or_insert(def);
        Ok(())
    }

    fn parse_typedef(&mut self) -> Result<()> {
        self.pos += 1; // 'typedef'
        let mut ty = self.parse_type_spec()?;
        let alias = self.expect_ident("typedef alias")?;
        if let Some(dim) = self.parse_array_dims()? {
            ty.array_len = Some(dim);
        }
        self.expect(&TokenKind::Semi, "';'")?;
        let fq = self.scoped(&alias);
        self.typedefs.insert(fq, ty.clone());
        self.typedefs.entry(alias).or_insert(ty);
        Ok(())
    }

    fn parse_const(&mut self) -> Result<()> {
        self.pos += 1; // 'const'
        let _ty = self.parse_type_spec()?;
        let name = self.expect_ident("const name")?;
        self.expect(&TokenKind::Equals, "'='")?;
        if let Ok(val) = self.parse_int_expr() {
            let fq = self.scoped(&name);
            self.consts.insert(fq, val);
            self.consts.entry(name).or_insert(val);
        } else {
            // Skip non-integer const literal (e.g. string/float) until ';'
            while let Some(tok) = self.peek() {
                if tok.kind == TokenKind::Semi {
                    break;
                }
                self.pos += 1;
            }
        }
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(())
    }

    fn parse_int_expr(&mut self) -> Result<i64> {
        match self.next() {
            Some(Token {
                kind: TokenKind::Int(n),
                ..
            }) => Ok(n),
            Some(Token {
                kind: TokenKind::Ident(ident),
                line,
            }) => {
                // Support scoped const `Mod::SIZE`
                let mut full = ident;
                while self.eat(&TokenKind::DoubleColon) {
                    let part = self.expect_ident("const identifier")?;
                    full.push_str("::");
                    full.push_str(&part);
                }
                let scoped = self.scoped(&full);
                let short = full.rsplit("::").next().unwrap_or(&full);
                self.consts
                    .get(&scoped)
                    .or_else(|| self.consts.get(&full))
                    .or_else(|| self.consts.get(short))
                    .copied()
                    .ok_or_else(|| {
                        Error::Config(format!(
                            "IDL parse error at line {line}: unknown integer constant '{full}'"
                        ))
                    })
            }
            other => {
                let line = other.map_or(0, |t| t.line);
                Err(Error::Config(format!(
                    "IDL parse error at line {line}: expected integer constant"
                )))
            }
        }
    }

    fn parse_array_dims(&mut self) -> Result<Option<usize>> {
        let mut total: Option<usize> = None;
        while self.eat(&TokenKind::LBracket) {
            let dim = self.parse_int_expr()?.max(0) as usize;
            self.expect(&TokenKind::RBracket, "']'")?;
            total = Some(total.map_or(dim, |prev| prev.saturating_mul(dim)));
        }
        Ok(total)
    }

    fn parse_scoped_ident(&mut self) -> Result<String> {
        self.eat(&TokenKind::DoubleColon);
        let mut name = self.expect_ident("type identifier")?;
        while self.eat(&TokenKind::DoubleColon) {
            let part = self.expect_ident("scoped identifier")?;
            name.push_str("::");
            name.push_str(&part);
        }
        Ok(name)
    }

    fn parse_type_spec(&mut self) -> Result<TypeRef> {
        let line = self.peek().map_or(0, |t| t.line);
        // Leading `::` indicates global scoped type
        if self
            .peek()
            .is_some_and(|t| t.kind == TokenKind::DoubleColon)
        {
            let scoped = self.parse_scoped_ident()?;
            return Ok(self.resolve_named_type(&scoped));
        }

        let first = self.expect_ident("type name")?;
        match first.as_str() {
            "boolean" => Ok(basic_type("boolean")),
            "octet" | "uint8" => Ok(basic_type("uint8")),
            "int8" => Ok(basic_type("int8")),
            "char" => Ok(basic_type("char")),
            "wchar" => Ok(basic_type("uint16")),
            "short" | "int16" => Ok(basic_type("int16")),
            "uint16" => Ok(basic_type("uint16")),
            "int32" => Ok(basic_type("int32")),
            "uint32" => Ok(basic_type("uint32")),
            "int64" => Ok(basic_type("int64")),
            "uint64" => Ok(basic_type("uint64")),
            "float" => Ok(basic_type("float32")),
            "double" => Ok(basic_type("float64")),
            "long" => {
                if self.peek_ident("long") {
                    self.pos += 1;
                    Ok(basic_type("int64"))
                } else if self.peek_ident("double") {
                    self.pos += 1;
                    self.warnings.push(format!(
                        "line {line}: 'long double' mapped to 64-bit float64"
                    ));
                    Ok(basic_type("float64"))
                } else {
                    Ok(basic_type("int32"))
                }
            }
            "unsigned" => {
                let next = self.expect_ident("unsigned type qualifier")?;
                match next.as_str() {
                    "short" => Ok(basic_type("uint16")),
                    "long" => {
                        if self.peek_ident("long") {
                            self.pos += 1;
                            Ok(basic_type("uint64"))
                        } else {
                            Ok(basic_type("uint32"))
                        }
                    }
                    other => Err(Error::Config(format!(
                        "IDL parse error at line {line}: unsupported 'unsigned {other}'"
                    ))),
                }
            }
            "string" | "wstring" => {
                // Optional bound `<N>`
                if self.eat(&TokenKind::LAngle) {
                    let _bound = self.parse_int_expr()?;
                    self.expect(&TokenKind::RAngle, "'>'")?;
                }
                Ok(basic_type(&first))
            }
            "sequence" => {
                self.expect(&TokenKind::LAngle, "'<'")?;
                let mut elem = self.parse_type_spec()?;
                if self.eat(&TokenKind::Comma) {
                    let _bound = self.parse_int_expr()?;
                }
                self.expect(&TokenKind::RAngle, "'>'")?;
                elem.is_sequence = true;
                Ok(elem)
            }
            _ => {
                let mut name = first;
                while self.eat(&TokenKind::DoubleColon) {
                    let part = self.expect_ident("scoped type")?;
                    name.push_str("::");
                    name.push_str(&part);
                }
                Ok(self.resolve_named_type(&name))
            }
        }
    }

    fn peek_ident(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Token { kind: TokenKind::Ident(s), .. }) if s == kw)
    }

    fn resolve_struct_in_scope(&self, name: &str) -> Option<&StructDef> {
        let scoped = self.scoped(name);
        self.schema
            .structs
            .get(&scoped)
            .or_else(|| self.schema.resolve_struct(name))
    }

    fn resolve_named_type(&self, name: &str) -> TypeRef {
        let scoped = self.scoped(name);
        let short = name.rsplit("::").next().unwrap_or(name);
        if let Some(td) = self
            .typedefs
            .get(&scoped)
            .or_else(|| self.typedefs.get(name))
            .or_else(|| self.typedefs.get(short))
        {
            return td.clone();
        }
        let target = if let Some(st) = self
            .schema
            .structs
            .get(&scoped)
            .or_else(|| self.schema.resolve_struct(name))
        {
            st.name.clone()
        } else if let Some(en) = self
            .schema
            .enums
            .get(&scoped)
            .or_else(|| self.schema.resolve_enum(name))
        {
            en.name.clone()
        } else {
            name.to_owned()
        };
        TypeRef {
            kind: "nonBasic".to_owned(),
            non_basic: Some(target),
            array_len: None,
            is_sequence: false,
        }
    }
}

fn basic_type(name: &str) -> TypeRef {
    TypeRef {
        kind: name.to_owned(),
        non_basic: None,
        array_len: None,
        is_sequence: false,
    }
}
