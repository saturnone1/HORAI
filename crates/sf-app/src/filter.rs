//! Wireshark-style display filter: `tcp && frame.len > 20`, `!(ip.addr == 10.0.0.1)`.
//!
//! A field may have several values (`ip.addr` is source and destination). A comparison holds if
//! it holds for any of them, `!=` included, so "neither side is X" is `!(ip.addr == X)`.
//! Text without operators or field names is a plain keyword search.

use crate::{
    frame::{Direction, Frame},
    parse_hex,
};
use serde::Serialize;
use sf_core::TransportKind;
use std::{net::SocketAddr, str::FromStr};

/// Bounds recursion, since filters arrive from clients.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message} (위치 {position})")]
pub struct FilterError {
    pub message: String,
    /// Zero-based character (not byte) offset into the expression.
    pub position: usize,
    /// Characters concerned; 0 when something is missing at `position`.
    pub length: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Transport(TransportKind),
    Direction(Direction),
    IpAddr,
    IpSrc,
    IpDst,
    Port(Option<TransportKind>),
    FrameLen,
    FrameNumber,
    Text,
    Hex,
    Adapter,
}

impl Field {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "tcp" => Self::Transport(TransportKind::Tcp),
            "udp" => Self::Transport(TransportKind::Udp),
            "dds" => Self::Transport(TransportKind::Dds),
            "tx" => Self::Direction(Direction::Tx),
            "rx" => Self::Direction(Direction::Rx),
            "err" => Self::Direction(Direction::Err),
            "ip.addr" => Self::IpAddr,
            "ip.src" => Self::IpSrc,
            "ip.dst" => Self::IpDst,
            "tcp.port" => Self::Port(Some(TransportKind::Tcp)),
            "udp.port" => Self::Port(Some(TransportKind::Udp)),
            "port" => Self::Port(None),
            "frame.len" => Self::FrameLen,
            "frame.number" => Self::FrameNumber,
            "payload" | "info" => Self::Text,
            "hex" => Self::Hex,
            "adapter" => Self::Adapter,
            _ => return None,
        })
    }

    fn values(self, frame: &Frame) -> Vec<String> {
        let ip = |addr: Option<SocketAddr>| addr.map(|a| a.ip().to_string());
        let port = |addr: Option<SocketAddr>| addr.map(|a| a.port().to_string());
        let ends = |f: &dyn Fn(Option<SocketAddr>) -> Option<String>| {
            f(frame.src).into_iter().chain(f(frame.dst)).collect()
        };
        match self {
            Self::Transport(_) | Self::Direction(_) => vec![],
            Self::IpAddr => ends(&ip),
            Self::IpSrc => ip(frame.src).into_iter().collect(),
            Self::IpDst => ip(frame.dst).into_iter().collect(),
            Self::Port(Some(kind)) if kind != frame.transport => vec![],
            Self::Port(_) => ends(&port),
            Self::FrameLen => vec![frame.data.bytes().len().to_string()],
            Self::FrameNumber => vec![frame.seq.to_string()],
            Self::Text => vec![text(frame)],
            Self::Hex => vec![frame.data.hex()],
            Self::Adapter => ip(frame.adapter).into_iter().collect(),
        }
    }
}

/// A refused command has no payload; its reason is what there is to search.
fn text(frame: &Frame) -> String {
    match &frame.reason {
        Some(reason) => reason.clone(),
        None => frame.data.text().into_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Contains,
}

#[derive(Debug, Clone)]
enum Expr {
    All,
    Keyword(String),
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Bare(Field),
    Compare {
        field: Field,
        op: Op,
        /// Lowercase.
        value: String,
        number: Option<f64>,
    },
}

impl Expr {
    fn matches(&self, frame: &Frame) -> bool {
        match self {
            Self::All => true,
            Self::Keyword(word) => format!("{} {} {}", frame.peer, text(frame), frame.data.hex())
                .to_lowercase()
                .contains(word),
            Self::Not(inner) => !inner.matches(frame),
            Self::And(all) => all.iter().all(|e| e.matches(frame)),
            Self::Or(any) => any.iter().any(|e| e.matches(frame)),
            Self::Bare(Field::Transport(kind)) => frame.transport == *kind,
            Self::Bare(Field::Direction(dir)) => frame.dir == *dir,
            Self::Bare(field) => !field.values(frame).is_empty(),
            Self::Compare {
                field: Field::Hex,
                op: Op::Contains,
                value,
                ..
            } => hex_contains(frame.data.bytes(), value),
            Self::Compare {
                field,
                op,
                value,
                number,
            } => field
                .values(frame)
                .iter()
                .any(|v| compare(v, *op, value, *number)),
        }
    }
}

fn compare(actual: &str, op: Op, value: &str, number: Option<f64>) -> bool {
    let same = || actual.to_lowercase() == *value;
    let numbers = || parse_number(actual).zip(number);
    match op {
        Op::Contains => actual.to_lowercase().contains(value),
        Op::Eq => same() || numbers().is_some_and(|(a, b)| a == b),
        Op::Ne => !(same() || numbers().is_some_and(|(a, b)| a == b)),
        Op::Gt => numbers().is_some_and(|(a, b)| a > b),
        Op::Ge => numbers().is_some_and(|(a, b)| a >= b),
        Op::Lt => numbers().is_some_and(|(a, b)| a < b),
        Op::Le => numbers().is_some_and(|(a, b)| a <= b),
    }
}

fn parse_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    // `f64` also parses words such as "inf" and "nan".
    text.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c))
        .then(|| text.parse().ok())
        .flatten()
}

/// Whether `bytes` contain `pattern`. Whole bytes in any common spelling (`ff00`, `FF 00`) are
/// compared as bytes; anything else is searched in the `ff 00` rendering.
pub(crate) fn hex_contains(bytes: &[u8], pattern: &str) -> bool {
    match parse_hex(pattern) {
        Ok(needle) => bytes.windows(needle.len()).any(|w| w == needle),
        Err(_) => crate::to_hex(bytes).contains(&pattern.trim().to_lowercase()),
    }
}

/// A compiled filter. The empty expression matches everything.
#[derive(Debug, Clone)]
pub struct Filter(Expr);

impl Filter {
    pub fn all() -> Self {
        Self(Expr::All)
    }

    pub fn parse(expression: &str) -> Result<Self, FilterError> {
        let raw = expression.trim();
        if raw.is_empty() {
            return Ok(Self::all());
        }
        if !looks_like_expression(raw) {
            return Ok(Self(Expr::Keyword(raw.to_lowercase())));
        }
        let tokens = tokenize(expression)?;
        let mut parser = Parser {
            end: expression.trim_end().chars().count(),
            tokens,
            pos: 0,
            depth: 0,
        };
        let expr = parser.or()?;
        match parser.peek() {
            None => Ok(Self(expr)),
            Some(extra) => Err(extra.error("불필요한 토큰")),
        }
    }

    pub fn matches(&self, frame: &Frame) -> bool {
        self.0.matches(frame)
    }
}

impl FromStr for Filter {
    type Err = FilterError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

fn looks_like_expression(raw: &str) -> bool {
    if raw.contains(|c| "()!&|=<>".contains(c)) {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut rest = lower.as_str();
    while let Some(start) = rest.find(is_word) {
        let word_on = &rest[start..];
        let end = word_on.find(|c| !is_word(c)).unwrap_or(word_on.len());
        let (word, after) = word_on.split_at(end);
        let dotted = after
            .strip_prefix('.')
            .is_some_and(|a| a.starts_with(is_word));
        if matches!(
            word,
            "and" | "or" | "not" | "contains" | "tcp" | "udp" | "dds" | "tx" | "rx" | "err"
        ) || matches!(word, "port" | "payload" | "hex" | "info" | "adapter")
            || (dotted && matches!(word, "ip" | "frame"))
        {
            return true;
        }
        rest = after;
    }
    false
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    And,
    Or,
    Not,
    Open,
    Close,
    Op(Op),
    Word(String),
    Text(String),
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    position: usize,
    length: usize,
}

impl Token {
    fn error(&self, message: impl Into<String>) -> FilterError {
        FilterError {
            message: message.into(),
            position: self.position,
            length: self.length,
        }
    }
}

fn tokenize(expression: &str) -> Result<Vec<Token>, FilterError> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        i += 1;
        let kind = match (c, next) {
            (c, _) if c.is_whitespace() => continue,
            ('&', Some('&')) => Kind::And,
            ('|', Some('|')) => Kind::Or,
            ('=', Some('=')) => Kind::Op(Op::Eq),
            ('!', Some('=')) => Kind::Op(Op::Ne),
            ('>', Some('=')) => Kind::Op(Op::Ge),
            ('<', Some('=')) => Kind::Op(Op::Le),
            ('>', _) => Kind::Op(Op::Gt),
            ('<', _) => Kind::Op(Op::Lt),
            ('!', _) => Kind::Not,
            ('(', _) => Kind::Open,
            (')', _) => Kind::Close,
            ('&' | '|' | '=', _) => {
                return Err(FilterError {
                    message: format!("'{c}' 하나만으로는 연산자가 아닙니다 ('{c}{c}' 사용)"),
                    position: start,
                    length: 1,
                })
            }
            ('"' | '\'', _) => {
                let mut text = String::new();
                loop {
                    match chars.get(i) {
                        None => {
                            return Err(FilterError {
                                message: "닫히지 않은 문자열 따옴표".into(),
                                position: start,
                                length: chars.len() - start,
                            })
                        }
                        Some(&end) if end == c => break,
                        Some('\\') if i + 1 < chars.len() => {
                            text.push(chars[i + 1]);
                            i += 2;
                        }
                        Some(&other) => {
                            text.push(other);
                            i += 1;
                        }
                    }
                }
                i += 1;
                Kind::Text(text)
            }
            _ => {
                while chars
                    .get(i)
                    .is_some_and(|c| !c.is_whitespace() && !"()!&|=<>".contains(*c))
                {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                match word.to_ascii_lowercase().as_str() {
                    "and" => Kind::And,
                    "or" => Kind::Or,
                    "not" => Kind::Not,
                    "contains" => Kind::Op(Op::Contains),
                    _ => Kind::Word(word),
                }
            }
        };
        if matches!(
            kind,
            Kind::And | Kind::Or | Kind::Op(Op::Eq | Op::Ne | Op::Ge | Op::Le)
        ) && i == start + 1
        {
            i += 1; // two-character operator
        }
        tokens.push(Token {
            kind,
            position: start,
            length: i - start,
        });
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    end: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn take(&mut self, kind: &Kind) -> bool {
        let found = self.peek().is_some_and(|t| t.kind == *kind);
        self.pos += usize::from(found);
        found
    }

    fn missing(&self, message: &str) -> FilterError {
        self.peek().map_or_else(
            || FilterError {
                message: message.into(),
                position: self.end,
                length: 0,
            },
            |token| token.error(message),
        )
    }

    fn or(&mut self) -> Result<Expr, FilterError> {
        let mut terms = vec![self.and()?];
        while self.take(&Kind::Or) {
            terms.push(self.and()?);
        }
        Ok(single_or(terms, Expr::Or))
    }

    fn and(&mut self) -> Result<Expr, FilterError> {
        let mut terms = vec![self.not()?];
        while self.take(&Kind::And) {
            terms.push(self.not()?);
        }
        Ok(single_or(terms, Expr::And))
    }

    fn not(&mut self) -> Result<Expr, FilterError> {
        if self.depth >= MAX_DEPTH {
            return Err(self.missing("표현식이 너무 깊게 중첩됐습니다"));
        }
        self.depth += 1;
        let expr = if self.take(&Kind::Not) {
            Expr::Not(Box::new(self.not()?))
        } else {
            self.atom()?
        };
        self.depth -= 1;
        Ok(expr)
    }

    fn atom(&mut self) -> Result<Expr, FilterError> {
        let Some(token) = self.peek().cloned() else {
            return Err(self.missing("표현식이 불완전합니다"));
        };
        if self.take(&Kind::Open) {
            let inner = self.or()?;
            if !self.take(&Kind::Close) {
                return Err(self.missing("닫는 괄호 ) 누락"));
            }
            return Ok(inner);
        }
        let Kind::Word(word) = &token.kind else {
            return Err(token.error("예상치 못한 토큰"));
        };
        let field = Field::parse(&word.to_ascii_lowercase())
            .ok_or_else(|| token.error(format!("알 수 없는 필드: {word}")))?;
        self.pos += 1;
        let Some(&Token {
            kind: Kind::Op(op), ..
        }) = self.peek()
        else {
            return Ok(Expr::Bare(field));
        };
        if matches!(field, Field::Transport(_) | Field::Direction(_)) {
            return Err(token.error(format!("{word}에는 비교할 값이 없습니다")));
        }
        self.pos += 1;
        let Some(rhs) = self.peek().cloned() else {
            return Err(self.missing("비교 값 누락"));
        };
        let (Kind::Word(value) | Kind::Text(value)) = &rhs.kind else {
            return Err(rhs.error("비교 값 누락"));
        };
        self.pos += 1;
        let number = parse_number(value);
        if matches!(op, Op::Gt | Op::Ge | Op::Lt | Op::Le) && number.is_none() {
            return Err(rhs.error("크기 비교에는 숫자가 필요합니다"));
        }
        Ok(Expr::Compare {
            field,
            op,
            value: value.to_lowercase(),
            number,
        })
    }
}

fn single_or(mut terms: Vec<Expr>, many: fn(Vec<Expr>) -> Expr) -> Expr {
    if terms.len() == 1 {
        terms.remove(0)
    } else {
        many(terms)
    }
}
