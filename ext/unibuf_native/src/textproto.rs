//! The textproto parser, a method-for-method port of
//! `Unibuf::Parsers::Textproto::Grammar` + `Processor`.
//!
//! The reference grammar is a Parslet grammar, so every construct here
//! mirrors its precise token rules (including the `-` sign allowing
//! whitespace/comments before the number, string concatenation, and
//! the Processor's sequential escape replacement). The Rust parser
//! returns the `Vec<Field>` the typed `Native::Message` wraps; the
//! Ruby wrapper builds `Unibuf::Models::Message` from it.

use crate::error::EngineError;
use crate::schema_common::{is_space, ruby_to_f, ruby_to_i};
use crate::value::{Enc, Field, Value};

pub fn parse(input: &[u8], enc: Enc) -> Result<Vec<Field>, EngineError> {
    let mut parser = Parser { input, pos: 0, enc };
    parser.skip_ws();
    let mut fields = Vec::new();
    while !parser.eof() {
        match parser.parse_field() {
            Some(field) => {
                fields.push(field);
                parser.skip_ws();
            }
            None => return Err(parser.error("Textproto parse error")),
        }
    }
    Ok(fields)
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
    enc: Enc,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.input.get(self.pos + offset).copied()
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn error(&self, message: &str) -> EngineError {
        EngineError::Parse(format!("{message} at byte {}", self.pos))
    }

    /// `whitespace?` — whitespace and `#` / `//` comments.
    fn skip_ws(&mut self) {
        while let Some(byte) = self.peek() {
            if is_space(byte) {
                self.pos += 1;
                continue;
            }
            if byte == b'#' {
                while let Some(b) = self.bump() {
                    if b == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if byte == b'/' && self.peek_at(1) == Some(b'/') {
                self.pos += 2;
                while let Some(b) = self.bump() {
                    if b == b'\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn parse_ident(&mut self) -> Option<String> {
        let first = self.peek()?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        let start = self.pos;
        self.pos += 1;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_alphanumeric() || byte == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        Some(String::from_utf8_lossy(&self.input[start..self.pos]).into_owned())
    }

    fn parse_field(&mut self) -> Option<Field> {
        let save = self.pos;
        if let Some(field) = self.try_message_field() {
            return Some(field);
        }
        self.pos = save;
        self.try_scalar_field()
    }

    /// `message_field`: `name [":"] (message_value | message_list) [";"|","]`
    fn try_message_field(&mut self) -> Option<Field> {
        let save = self.pos;
        let Some(name) = self.parse_ident() else {
            self.pos = save;
            return None;
        };
        self.skip_ws();
        if self.peek() == Some(b':') {
            self.pos += 1;
            self.skip_ws();
        }
        let value = self.try_message_value().or_else(|| self.try_message_list());
        let value = match value {
            Some(value) => value,
            None => {
                self.pos = save;
                return None;
            }
        };
        self.skip_ws();
        if matches!(self.peek(), Some(b';') | Some(b',')) {
            self.pos += 1;
        }
        self.skip_ws();
        Some(Field::new(name, value))
    }

    /// `scalar_field`: `name ":" scalar_value [";"|","]`
    fn try_scalar_field(&mut self) -> Option<Field> {
        let save = self.pos;
        let Some(name) = self.parse_ident() else {
            self.pos = save;
            return None;
        };
        self.skip_ws();
        if self.peek() != Some(b':') {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        self.skip_ws();
        let Some(value) = self.parse_scalar_value() else {
            self.pos = save;
            return None;
        };
        self.skip_ws();
        if matches!(self.peek(), Some(b';') | Some(b',')) {
            self.pos += 1;
        }
        self.skip_ws();
        Some(Field::new(name, value))
    }

    fn parse_message_fields(&mut self, close: u8) -> Option<Vec<Field>> {
        self.skip_ws();
        let mut fields = Vec::new();
        while !self.eof() && self.peek() != Some(close) {
            let field = self.parse_field()?;
            fields.push(field);
            self.skip_ws();
        }
        Some(fields)
    }

    /// `message_value`: `{ message }` or `< message >`.
    fn try_message_value(&mut self) -> Option<Value> {
        let save = self.pos;
        let close = match self.peek() {
            Some(b'{') => b'}',
            Some(b'<') => b'>',
            _ => return None,
        };
        self.pos += 1;
        let Some(fields) = self.parse_message_fields(close) else {
            self.pos = save;
            return None;
        };
        self.skip_ws();
        if self.peek() != Some(close) {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        Some(Value::Message(fields))
    }

    /// `message_list`: `[ message_value { "," message_value } ]`
    fn try_message_list(&mut self) -> Option<Value> {
        if self.peek() != Some(b'[') {
            return None;
        }
        let save = self.pos;
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() != Some(b']') {
            let Some(first) = self.try_message_value() else {
                self.pos = save;
                return None;
            };
            items.push(first);
            loop {
                let entry = self.pos;
                self.skip_ws();
                if self.peek() != Some(b',') {
                    self.pos = entry;
                    break;
                }
                self.pos += 1;
                self.skip_ws();
                let Some(item) = self.try_message_value() else {
                    self.pos = entry;
                    break;
                };
                items.push(item);
            }
        }
        self.skip_ws();
        if self.peek() != Some(b']') {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        Some(Value::Array(items))
    }

    /// `scalar_list`: `[ scalar_value { "," scalar_value } ]`
    fn try_scalar_list(&mut self) -> Option<Value> {
        if self.peek() != Some(b'[') {
            return None;
        }
        let save = self.pos;
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() != Some(b']') {
            let Some(first) = self.parse_scalar_value() else {
                self.pos = save;
                return None;
            };
            items.push(first);
            loop {
                let entry = self.pos;
                self.skip_ws();
                if self.peek() != Some(b',') {
                    self.pos = entry;
                    break;
                }
                self.pos += 1;
                self.skip_ws();
                let Some(item) = self.parse_scalar_value() else {
                    self.pos = entry;
                    break;
                };
                items.push(item);
            }
        }
        self.skip_ws();
        if self.peek() != Some(b']') {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        Some(Value::Array(items))
    }

    /// `scalar_value`: `string_value | number | identifier | scalar_list`
    fn parse_scalar_value(&mut self) -> Option<Value> {
        let save = self.pos;
        if let Some(value) = self.try_string_value() {
            return Some(value);
        }
        self.pos = save;
        if let Some(value) = self.try_number() {
            return Some(value);
        }
        self.pos = save;
        if let Some(ident) = self.parse_ident() {
            return Some(self.identifier_value(&ident));
        }
        self.pos = save;
        self.try_scalar_list()
    }

    fn identifier_value(&self, ident: &str) -> Value {
        match ident.to_ascii_lowercase().as_str() {
            "true" | "t" => Value::Bool(true),
            "false" | "f" => Value::Bool(false),
            _ => Value::Str(ident.as_bytes().to_vec(), self.enc),
        }
    }

    /// `string_value`: one or more string parts concatenated (whitespace
    /// and comments may separate the parts).
    fn try_string_value(&mut self) -> Option<Value> {
        let first = self.parse_string_literal()?;
        let mut parts = vec![unescape_string(&first)];
        loop {
            let entry = self.pos;
            self.skip_ws();
            match self.parse_string_literal() {
                Some(part) => parts.push(unescape_string(&part)),
                None => {
                    self.pos = entry;
                    break;
                }
            }
        }
        if parts.len() == 1 {
            Some(Value::Str(
                parts.into_iter().next().unwrap_or_default(),
                self.enc,
            ))
        } else {
            let mut joined = Vec::new();
            for part in parts {
                joined.extend_from_slice(&part);
            }
            Some(Value::Str(joined, self.enc))
        }
    }

    /// Parse a quoted string literal, returning the raw content between
    /// the quotes (escape sequences left intact for the Processor's
    /// sequential unescape, as the reference does).
    fn parse_string_literal(&mut self) -> Option<Vec<u8>> {
        let quote = self.peek()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        loop {
            let byte = self.peek()?;
            if byte == quote {
                let content = self.input[start..self.pos].to_vec();
                self.pos += 1;
                return Some(content);
            }
            if byte == b'\\' {
                self.consume_escape();
            } else {
                self.pos += 1;
            }
        }
    }

    /// Consume one grammar `escape` if present at the backslash;
    /// otherwise consume just the backslash (the grammar's
    /// `(escape | any)` falls back to `any` for invalid escapes).
    fn consume_escape(&mut self) {
        // At a backslash.
        let next = self.peek_at(1);
        let Some(next) = next else {
            self.pos += 1;
            return;
        };
        match next {
            b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'?' | b'\\' | b'\'' | b'"' => {
                self.pos += 2;
            }
            b'0'..=b'7' => {
                self.pos += 2;
                for _ in 0..2 {
                    if matches!(self.peek(), Some(b'0'..=b'7')) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
            }
            b'x' => {
                if matches!(self.peek_at(2), Some(b) if b.is_ascii_hexdigit()) {
                    self.pos += 3;
                    if matches!(self.peek(), Some(b) if b.is_ascii_hexdigit()) {
                        self.pos += 1;
                    }
                } else {
                    self.pos += 1;
                }
            }
            _ => self.pos += 1,
        }
    }

    /// `number`: `signed_number | unsigned_number`.
    fn try_number(&mut self) -> Option<Value> {
        let save = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
            self.skip_ws();
            if let Some(inner) = self.try_unsigned_number() {
                return Some(match inner {
                    Value::Int(value) => Value::Int(value.saturating_neg()),
                    Value::Float(value) => Value::Float(-value),
                    other => other,
                });
            }
            self.pos = save;
        }
        self.try_unsigned_number()
    }

    /// `unsigned_number`: `float_token | hex_int | oct_int | dec_int`.
    fn try_unsigned_number(&mut self) -> Option<Value> {
        let save = self.pos;
        if let Some(token) = self.scan_float_token() {
            return Some(Value::Float(ruby_to_f(&token)));
        }
        self.pos = save;
        if let Some(token) = self.scan_hex_int() {
            return Some(Value::Int(ruby_to_i(&token)));
        }
        self.pos = save;
        if let Some(token) = self.scan_oct_int() {
            return Some(Value::Int(ruby_to_i(&token)));
        }
        self.pos = save;
        self.scan_dec_int()
            .map(|token| Value::Int(ruby_to_i(&token)))
    }

    fn scan_dec_lit(&mut self) -> Option<()> {
        match self.peek()? {
            b'0' => {
                self.pos += 1;
                Some(())
            }
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
                Some(())
            }
            _ => None,
        }
    }

    fn scan_digits(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn scan_exp(&mut self) -> bool {
        let save = self.pos;
        match self.peek() {
            Some(b'e') | Some(b'E') => self.pos += 1,
            _ => return false,
        }
        if matches!(self.peek(), Some(b'+') | Some(b'-')) {
            self.pos += 1;
        }
        if self.scan_digits() {
            true
        } else {
            self.pos = save;
            false
        }
    }

    fn scan_float_lit(&mut self) -> bool {
        let save = self.pos;
        // "." dec+ exp?
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if self.scan_digits() {
                self.scan_exp();
                return true;
            }
            self.pos = save;
            return false;
        }
        // dec_lit "." dec* exp?
        if self.scan_dec_lit().is_none() {
            self.pos = save;
            return false;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            self.scan_exp();
            return true;
        }
        // dec_lit exp
        if self.scan_exp() {
            return true;
        }
        self.pos = save;
        false
    }

    fn scan_float_token(&mut self) -> Option<String> {
        let save = self.pos;
        if self.scan_float_lit() {
            if matches!(self.peek(), Some(b'f') | Some(b'F')) {
                self.pos += 1;
            }
            return Some(String::from_utf8_lossy(&self.input[save..self.pos]).into_owned());
        }
        self.pos = save;
        // dec_lit F/f
        self.scan_dec_lit()?;
        if matches!(self.peek(), Some(b'f') | Some(b'F')) {
            self.pos += 1;
            Some(String::from_utf8_lossy(&self.input[save..self.pos]).into_owned())
        } else {
            self.pos = save;
            None
        }
    }

    fn scan_hex_int(&mut self) -> Option<String> {
        let save = self.pos;
        if self.peek() != Some(b'0') {
            return None;
        }
        if !matches!(self.peek_at(1), Some(b'x') | Some(b'X')) {
            return None;
        }
        self.pos += 2;
        if !matches!(self.peek(), Some(b) if b.is_ascii_hexdigit()) {
            self.pos = save;
            return None;
        }
        while matches!(self.peek(), Some(b) if b.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        Some(String::from_utf8_lossy(&self.input[save..self.pos]).into_owned())
    }

    fn scan_oct_int(&mut self) -> Option<String> {
        let save = self.pos;
        if self.peek() != Some(b'0') {
            return None;
        }
        self.pos += 1;
        let digits_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'7')) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            self.pos = save;
            return None;
        }
        Some(String::from_utf8_lossy(&self.input[save..self.pos]).into_owned())
    }

    fn scan_dec_int(&mut self) -> Option<String> {
        let save = self.pos;
        self.scan_dec_lit()?;
        Some(String::from_utf8_lossy(&self.input[save..self.pos]).into_owned())
    }
}

/// The Processor's `unescape_string`: sequential literal replacements,
/// in the reference's order.
fn unescape_string(raw: &[u8]) -> Vec<u8> {
    let mut current = raw.to_vec();
    for (from, to) in [
        (b"\\n".as_slice(), b'\n'),
        (b"\\t".as_slice(), b'\t'),
        (b"\\r".as_slice(), b'\r'),
        (b"\\\"".as_slice(), b'"'),
        (b"\\'".as_slice(), b'\''),
        (b"\\\\".as_slice(), b'\\'),
    ] {
        current = replace_all(&current, from, to);
    }
    current
}

fn replace_all(input: &[u8], pattern: &[u8], replacement: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if input[index..].starts_with(pattern) {
            out.push(replacement);
            index += pattern.len();
        } else {
            out.push(input[index]);
            index += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(source: &str) -> Vec<Field> {
        parse(source.as_bytes(), Enc::Utf8).expect("parse should succeed")
    }

    fn pairs(fields: &[Field]) -> Vec<(&str, &Value)> {
        fields
            .iter()
            .map(|field| (field.name.as_str(), &field.value))
            .collect()
    }

    fn text(value: &str) -> Value {
        Value::Str(value.as_bytes().to_vec(), Enc::Utf8)
    }

    #[test]
    fn parses_scalars_and_identifiers() {
        let fields = parse_ok("name: \"test\" count: 42 pi: 3.14 flag: true off: f");
        assert_eq!(
            pairs(&fields),
            vec![
                ("name", &text("test")),
                ("count", &Value::Int(42)),
                ("pi", &Value::Float(3.14)),
                ("flag", &Value::Bool(true)),
                ("off", &Value::Bool(false)),
            ]
        );
    }

    #[test]
    fn parses_nested_messages_and_lists() {
        let fields =
            parse_ok("msg { a: 1 b: \"x\" } tags: [\"a\", \"b\"] items: [{id: 1}, {id: 2}]");
        assert_eq!(
            fields[0].value,
            Value::Message(vec![
                Field::new("a", Value::Int(1)),
                Field::new("b", text("x")),
            ])
        );
        assert_eq!(fields[1].value, Value::Array(vec![text("a"), text("b")]));
        assert_eq!(
            fields[2].value,
            Value::Array(vec![
                Value::Message(vec![Field::new("id", Value::Int(1))]),
                Value::Message(vec![Field::new("id", Value::Int(2))]),
            ])
        );
    }

    #[test]
    fn handles_single_and_empty_lists() {
        assert_eq!(
            parse_ok("a: [1]")[0].value,
            Value::Array(vec![Value::Int(1)])
        );
        assert_eq!(parse_ok("a: []")[0].value, Value::Array(vec![]));
        assert_eq!(
            parse_ok("a: [{x: 1}]")[0].value,
            Value::Array(vec![Value::Message(vec![Field::new("x", Value::Int(1))])])
        );
    }

    #[test]
    fn handles_negative_and_radix_numbers_like_ruby() {
        let fields = parse_ok("a: - 42 b: -0x10 c: -010 d: 010 e: 0x10 f: .5 g: 1. h: 3f i: 1e3");
        assert_eq!(
            pairs(&fields),
            vec![
                ("a", &Value::Int(-42)),
                ("b", &Value::Int(0)),
                ("c", &Value::Int(-10)),
                ("d", &Value::Int(10)),
                ("e", &Value::Int(0)),
                ("f", &Value::Float(0.5)),
                ("g", &Value::Float(1.0)),
                ("h", &Value::Float(3.0)),
                ("i", &Value::Float(1000.0)),
            ]
        );
    }

    #[test]
    fn concatenates_strings_and_unescapes() {
        let fields = parse_ok("s: \"line one\" \"line two\" t: \"a\\nb\\tc\\\\d\\\"e\"");
        assert_eq!(fields[0].value, text("line oneline two"));
        assert_eq!(fields[1].value, text("a\nb\tc\\d\"e"));
    }

    #[test]
    fn supports_comments_and_empty_messages() {
        let fields = parse_ok("# lead\na: 1 // tail\nb {} c <> d: <x: 2>");
        assert_eq!(fields[0].name, "a");
        assert_eq!(fields[0].value, Value::Int(1));
        assert_eq!(fields[1].value, Value::Message(vec![]));
        assert_eq!(fields[2].value, Value::Message(vec![]));
        assert_eq!(
            fields[3].value,
            Value::Message(vec![Field::new("x", Value::Int(2))])
        );
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse(b"a: ", Enc::Utf8).is_err());
        assert!(parse(b"a: [1, 2", Enc::Utf8).is_err());
        assert!(parse(b"a: {x: 1", Enc::Utf8).is_err());
        assert!(parse(b": 1", Enc::Utf8).is_err());
    }
}
