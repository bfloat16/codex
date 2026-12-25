//! Lightweight parser for Codex `.rules` files.
//!
//! Replaces the full `starlark` VM/parser dependency with a small, dependency-free
//! parser supporting the declarative `.rules` subset:
//! - comments (`# ...`) and blank lines
//! - top-level rule calls (`prefix_rule(...)`, `network_rule(...)`, `host_executable(...)`)
//! - simple top-level variable bindings (`NAME = expr`)
//! - string literals (single/double/triple-quoted, raw `r"..."`, standard escapes, implicit adjacency)
//! - list/tuple literals (`[...]`, `(...)`), `None`, `True`/`False`, integers, and `+` concat

use std::collections::HashMap;

use crate::error::Error;
use crate::error::ErrorLocation;
use crate::error::Result;
use crate::error::TextPosition;
use crate::error::TextRange;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RuleValue {
    Str(String),
    List(Vec<RuleValue>),
    None,
    Bool(bool),
    Int(i64),
}

impl RuleValue {
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Self::Str(_) => "string",
            Self::List(_) => "list",
            Self::None => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn into_list(self) -> Option<Vec<RuleValue>> {
        match self {
            Self::List(items) => Some(items),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct RuleCall {
    pub(crate) name: String,
    pub(crate) positional: Vec<RuleValue>,
    pub(crate) keyword: HashMap<String, RuleValue>,
    pub(crate) location: ErrorLocation,
}

pub(crate) fn parse_rule_calls(path: &str, src: &str) -> Result<Vec<RuleCall>> {
    let mut parser = RulesParser::new(path, src);
    parser.parse_file()
}

struct RulesParser<'a> {
    path: &'a str,
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    column: usize,
    bindings: HashMap<String, RuleValue>,
}

impl<'a> RulesParser<'a> {
    fn new(path: &'a str, src: &'a str) -> Self {
        Self {
            path,
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            column: 1,
            bindings: HashMap::new(),
        }
    }

    fn position(&self) -> TextPosition {
        TextPosition {
            line: self.line,
            column: self.column,
        }
    }

    fn location_from(&self, start: TextPosition) -> ErrorLocation {
        ErrorLocation {
            path: self.path.to_string(),
            range: TextRange {
                start,
                end: self.position(),
            },
        }
    }

    fn err_at(&self, start: TextPosition, message: impl Into<String>) -> Error {
        Error::parse(message, Some(self.location_from(start)))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    /// Skip spaces, tabs, carriage returns, newlines, and `# ...` comments.
    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.next_char();
                }
                Some(b'#') => {
                    while let Some(ch) = self.next_char() {
                        if ch == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    /// Skip horizontal whitespace (` `, `\t`, `\r`) and `#` comments without consuming `\n`.
    fn skip_inline_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\r') = self.peek() {
            self.next_char();
        }
        if self.peek() == Some(b'#') {
            while let Some(ch) = self.peek() {
                if ch == b'\n' {
                    break;
                }
                self.next_char();
            }
        }
    }

    fn parse_file(&mut self) -> Result<Vec<RuleCall>> {
        let mut calls = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b';') {
                self.next_char();
                continue;
            }
            if self.peek().is_none() {
                break;
            }
            let start = self.position();
            let ident = self.parse_ident()?;
            self.skip_inline_ws();
            match self.peek() {
                Some(b'(') => {
                    let call = self.parse_call(ident, start)?;
                    calls.push(call);
                }
                Some(b'=') => {
                    self.next_char();
                    self.skip_inline_ws();
                    let value = self.parse_expr(/*allow_multiline_adjacent_str*/ false)?;
                    self.bindings.insert(ident, value);
                }
                other => {
                    return Err(self.err_at(
                        start,
                        format!(
                            "expected `(` or `=` after `{ident}`, got {}",
                            describe_byte(other)
                        ),
                    ));
                }
            }
            self.skip_inline_ws();
            match self.peek() {
                None => break,
                Some(b'\n' | b';') => {
                    self.next_char();
                }
                other => {
                    return Err(self.err_at(
                        self.position(),
                        format!("unexpected token after statement: {}", describe_byte(other)),
                    ));
                }
            }
        }
        Ok(calls)
    }

    fn parse_call(&mut self, name: String, start: TextPosition) -> Result<RuleCall> {
        // Consume `(`.
        self.next_char();
        let mut positional = Vec::new();
        let mut keyword = HashMap::new();

        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b')') {
                self.next_char();
                break;
            }
            if self.peek().is_none() {
                return Err(self.err_at(start, format!("unclosed call `{name}(...`")));
            }

            let arg_start = self.position();
            if let Some(kw_name) = self.try_parse_kwarg_name() {
                let value = self.parse_expr(/*allow_multiline_adjacent_str*/ true)?;
                if keyword.insert(kw_name.clone(), value).is_some() {
                    return Err(self.err_at(
                        arg_start,
                        format!("duplicate keyword argument `{kw_name}` in call to `{name}`"),
                    ));
                }
            } else {
                if !keyword.is_empty() {
                    return Err(self.err_at(
                        arg_start,
                        format!("positional argument cannot follow keyword argument in `{name}`"),
                    ));
                }
                let value = self.parse_expr(/*allow_multiline_adjacent_str*/ true)?;
                positional.push(value);
            }

            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.next_char();
                }
                Some(b')') => {
                    self.next_char();
                    break;
                }
                other => {
                    return Err(self.err_at(
                        self.position(),
                        format!(
                            "expected `,` or `)` in call to `{name}`, got {}",
                            describe_byte(other)
                        ),
                    ));
                }
            }
        }

        Ok(RuleCall {
            name,
            positional,
            keyword,
            location: self.location_from(start),
        })
    }

    /// Look ahead for `<ident> <ws>* =` (and not `==`). If matched, consumes through `=`.
    fn try_parse_kwarg_name(&mut self) -> Option<String> {
        let saved_pos = self.pos;
        let saved_line = self.line;
        let saved_col = self.column;

        if !self.peek().is_some_and(is_ident_start) {
            return None;
        }
        let ident = self.parse_ident().ok()?;
        self.skip_ws_and_comments();
        if self.peek() == Some(b'=') && self.peek_at(1) != Some(b'=') {
            self.next_char();
            self.skip_ws_and_comments();
            return Some(ident);
        }
        self.pos = saved_pos;
        self.line = saved_line;
        self.column = saved_col;
        None
    }

    fn parse_expr(&mut self, inside_delimiters: bool) -> Result<RuleValue> {
        let mut left = self.parse_primary(inside_delimiters)?;
        loop {
            if inside_delimiters {
                self.skip_ws_and_comments();
            } else {
                self.skip_inline_ws();
            }
            if self.peek() != Some(b'+') {
                break;
            }
            let op_start = self.position();
            self.next_char();
            if inside_delimiters {
                self.skip_ws_and_comments();
            } else {
                self.skip_inline_ws();
            }
            let right = self.parse_primary(inside_delimiters)?;
            left = match (left, right) {
                (RuleValue::Str(mut a), RuleValue::Str(b)) => {
                    a.push_str(&b);
                    RuleValue::Str(a)
                }
                (RuleValue::List(mut a), RuleValue::List(b)) => {
                    a.extend(b);
                    RuleValue::List(a)
                }
                (l, r) => {
                    return Err(self.err_at(
                        op_start,
                        format!(
                            "cannot concatenate `{}` and `{}` with `+`",
                            l.type_name(),
                            r.type_name()
                        ),
                    ));
                }
            };
        }
        Ok(left)
    }

    fn parse_primary(&mut self, inside_delimiters: bool) -> Result<RuleValue> {
        if inside_delimiters {
            self.skip_ws_and_comments();
        } else {
            self.skip_inline_ws();
        }
        let start = self.position();
        match self.peek() {
            Some(b'"' | b'\'') => self.parse_concatenated_string(inside_delimiters),
            Some(b'r' | b'R') if matches!(self.peek_at(1), Some(b'"' | b'\'')) => {
                self.parse_concatenated_string(inside_delimiters)
            }
            Some(b'[') => self.parse_list(b'[', b']'),
            Some(b'(') => self.parse_paren_or_tuple(),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_int(),
            Some(b) if is_ident_start(b) => {
                let ident = self.parse_ident()?;
                match ident.as_str() {
                    "None" => Ok(RuleValue::None),
                    "True" => Ok(RuleValue::Bool(true)),
                    "False" => Ok(RuleValue::Bool(false)),
                    _ => {
                        self.bindings.get(&ident).cloned().ok_or_else(|| {
                            self.err_at(start, format!("unknown identifier `{ident}`"))
                        })
                    }
                }
            }
            other => Err(self.err_at(
                start,
                format!("unexpected token in expression: {}", describe_byte(other)),
            )),
        }
    }

    fn parse_concatenated_string(&mut self, inside_delimiters: bool) -> Result<RuleValue> {
        let mut combined = self.parse_single_string()?;
        loop {
            let saved = (self.pos, self.line, self.column);
            if inside_delimiters {
                self.skip_ws_and_comments();
            } else {
                self.skip_inline_ws();
            }
            let next_is_string = matches!(self.peek(), Some(b'"' | b'\''))
                || (matches!(self.peek(), Some(b'r' | b'R'))
                    && matches!(self.peek_at(1), Some(b'"' | b'\'')));
            if next_is_string {
                combined.push_str(&self.parse_single_string()?);
            } else {
                (self.pos, self.line, self.column) = saved;
                break;
            }
        }
        Ok(RuleValue::Str(combined))
    }

    fn parse_single_string(&mut self) -> Result<String> {
        let start = self.position();
        let raw = if matches!(self.peek(), Some(b'r' | b'R')) {
            self.next_char();
            true
        } else {
            false
        };
        let quote = match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.next_char();
                q
            }
            other => {
                return Err(self.err_at(
                    start,
                    format!("expected string quote, got {}", describe_byte(other)),
                ));
            }
        };
        let triple = self.peek() == Some(quote) && self.peek_at(1) == Some(quote);
        if triple {
            self.next_char();
            self.next_char();
        }

        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            if ch == quote as char {
                if triple {
                    if self.peek() == Some(quote) && self.peek_at(1) == Some(quote) {
                        self.next_char();
                        self.next_char();
                        return Ok(out);
                    }
                    out.push(ch);
                    continue;
                }
                return Ok(out);
            }
            if !triple && ch == '\n' {
                return Err(self.err_at(start, "unterminated string literal (unexpected newline)"));
            }
            if ch == '\\' {
                if raw {
                    out.push('\\');
                    if let Some(next) = self.next_char() {
                        out.push(next);
                    }
                    continue;
                }
                let esc = self
                    .next_char()
                    .ok_or_else(|| self.err_at(start, "unterminated escape in string literal"))?;
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '0' => out.push('\0'),
                    'a' => out.push('\x07'),
                    'b' => out.push('\x08'),
                    'f' => out.push('\x0c'),
                    'v' => out.push('\x0b'),
                    '\n' => {}
                    '\r' => {
                        if self.peek() == Some(b'\n') {
                            self.next_char();
                        }
                    }
                    'x' => out.push(self.parse_hex_escape(2, start)?),
                    'u' => out.push(self.parse_hex_escape(4, start)?),
                    'U' => out.push(self.parse_hex_escape(8, start)?),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else {
                out.push(ch);
            }
        }
        Err(self.err_at(start, "unterminated string literal"))
    }

    fn parse_hex_escape(&mut self, digits: usize, start: TextPosition) -> Result<char> {
        let mut hex = String::with_capacity(digits);
        for _ in 0..digits {
            let ch = self
                .next_char()
                .ok_or_else(|| self.err_at(start, "incomplete hex escape in string literal"))?;
            hex.push(ch);
        }
        let code = u32::from_str_radix(&hex, 16)
            .map_err(|_| self.err_at(start, format!("invalid hex escape `{hex}`")))?;
        char::from_u32(code)
            .ok_or_else(|| self.err_at(start, format!("invalid unicode scalar `0x{hex}`")))
    }

    fn parse_list(&mut self, open: u8, close: u8) -> Result<RuleValue> {
        let start = self.position();
        debug_assert_eq!(self.peek(), Some(open));
        self.next_char();
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(close) {
                self.next_char();
                return Ok(RuleValue::List(items));
            }
            if self.peek().is_none() {
                return Err(self.err_at(start, format!("unclosed `{}`", open as char)));
            }
            items.push(self.parse_expr(/*inside_delimiters*/ true)?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.next_char();
                }
                Some(b) if b == close => {
                    self.next_char();
                    return Ok(RuleValue::List(items));
                }
                other => {
                    return Err(self.err_at(
                        self.position(),
                        format!(
                            "expected `,` or `{}`, got {}",
                            close as char,
                            describe_byte(other)
                        ),
                    ));
                }
            }
        }
    }

    fn parse_paren_or_tuple(&mut self) -> Result<RuleValue> {
        let start = self.position();
        self.next_char(); // consume `(`
        self.skip_ws_and_comments();
        if self.peek() == Some(b')') {
            self.next_char();
            return Ok(RuleValue::List(Vec::new()));
        }
        let first = self.parse_expr(/*inside_delimiters*/ true)?;
        self.skip_ws_and_comments();
        if self.peek() == Some(b')') {
            self.next_char();
            return Ok(first);
        }
        if self.peek() != Some(b',') {
            return Err(self.err_at(
                self.position(),
                format!("expected `,` or `)`, got {}", describe_byte(self.peek())),
            ));
        }
        self.next_char();
        let mut items = vec![first];
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b')') {
                self.next_char();
                return Ok(RuleValue::List(items));
            }
            if self.peek().is_none() {
                return Err(self.err_at(start, "unclosed `(`"));
            }
            items.push(self.parse_expr(/*inside_delimiters*/ true)?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.next_char();
                }
                Some(b')') => {
                    self.next_char();
                    return Ok(RuleValue::List(items));
                }
                other => {
                    return Err(self.err_at(
                        self.position(),
                        format!("expected `,` or `)`, got {}", describe_byte(other)),
                    ));
                }
            }
        }
    }

    fn parse_int(&mut self) -> Result<RuleValue> {
        let start = self.position();
        let mut text = String::new();
        if self.peek() == Some(b'-') {
            text.push('-');
            self.next_char();
        }
        while let Some(b'0'..=b'9') = self.peek() {
            if let Some(ch) = self.next_char() {
                text.push(ch);
            }
        }
        let value = text
            .parse::<i64>()
            .map_err(|_| self.err_at(start, format!("invalid integer `{text}`")))?;
        Ok(RuleValue::Int(value))
    }

    fn parse_ident(&mut self) -> Result<String> {
        let start = self.position();
        let mut ident = String::new();
        match self.peek() {
            Some(b) if is_ident_start(b) => {
                if let Some(ch) = self.next_char() {
                    ident.push(ch);
                }
            }
            other => {
                return Err(self.err_at(
                    start,
                    format!("expected identifier, got {}", describe_byte(other)),
                ));
            }
        }
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                if let Some(ch) = self.next_char() {
                    ident.push(ch);
                }
            } else {
                break;
            }
        }
        Ok(ident)
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn describe_byte(b: Option<u8>) -> String {
    match b {
        None => "end of file".to_string(),
        Some(b'\n') => "newline".to_string(),
        Some(byte) => format!("`{}`", byte as char),
    }
}
