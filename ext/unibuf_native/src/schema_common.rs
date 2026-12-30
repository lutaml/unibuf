//! Shared lexical helpers for the schema parsers (`proto3_schema.rs`,
//! `flatbuffers_schema.rs`, `capnproto_schema.rs`).
//!
//! The Ruby reference grammars are Parslet grammars; their whitespace,
//! comment and string rules are reproduced literally here so both tiers
//! accept and reject the same inputs. The numeric helpers reproduce
//! Ruby's `String#to_i` (base 10, prefix digits only — `"0x10".to_i` is
//! `0`, `"010".to_i` is `10`) and `String#to_f`, because the processors
//! call those methods on the raw token text.

use crate::error::EngineError;
use crate::value::{Enc, Value};

/// Ruby's ASCII `\s`.
pub fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// `String#to_i` with the default base 10: skip leading whitespace,
/// optional sign, then the leading decimal digit run. No digits → 0.
/// Values saturate rather than panic on overflow (Ruby integers are
/// unbounded; no schema the models can represent needs more than i128).
pub fn ruby_to_i(token: &str) -> i128 {
    let bytes = token.as_bytes();
    let mut index = 0;
    while index < bytes.len() && is_space(bytes[index]) {
        index += 1;
    }
    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }
    let mut value: i128 = 0;
    let mut digits = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(i128::from(bytes[index] - b'0'));
        digits += 1;
        index += 1;
    }
    if digits == 0 {
        return 0;
    }
    if negative {
        value.saturating_neg()
    } else {
        value
    }
}

/// `String#to_f`: skip leading whitespace, optional sign, digits with
/// optional fraction, then an exponent only when it is complete
/// (`"1e".to_f == 1.0`). Trailing characters (`"3f".to_f`, `"3.14f"`)
/// are ignored.
pub fn ruby_to_f(token: &str) -> f64 {
    let bytes = token.as_bytes();
    let mut index = 0;
    while index < bytes.len() && is_space(bytes[index]) {
        index += 1;
    }

    let start = index;
    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }

    let int_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let int_digits = &bytes[int_start..index];

    let mut frac_digits: &[u8] = &[];
    if index < bytes.len() && bytes[index] == b'.' {
        let after_dot = index + 1;
        let mut frac_end = after_dot;
        while frac_end < bytes.len() && bytes[frac_end].is_ascii_digit() {
            frac_end += 1;
        }
        // Ruby consumes the dot even with no following digits ("1.".to_f == 1.0).
        frac_digits = &bytes[after_dot..frac_end];
        index = frac_end;
    }

    // At least one digit before the dot (or after it) is required.
    if int_digits.is_empty() && frac_digits.is_empty() {
        let _ = start;
        return 0.0;
    }

    let mut exponent: Option<(bool, &[u8])> = None;
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        let mut cursor = index + 1;
        let mut exp_negative = false;
        if cursor < bytes.len() && (bytes[cursor] == b'+' || bytes[cursor] == b'-') {
            exp_negative = bytes[cursor] == b'-';
            cursor += 1;
        }
        let exp_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > exp_start {
            exponent = Some((exp_negative, &bytes[exp_start..cursor]));
            index = cursor;
        }
    }
    let _ = index;

    let mut canonical = String::new();
    if negative {
        canonical.push('-');
    }
    if int_digits.is_empty() {
        canonical.push('0');
    } else {
        canonical.push_str(std::str::from_utf8(int_digits).unwrap_or("0"));
    }
    canonical.push('.');
    if frac_digits.is_empty() {
        canonical.push('0');
    } else {
        canonical.push_str(std::str::from_utf8(frac_digits).unwrap_or("0"));
    }
    if let Some((exp_negative, digits)) = exponent {
        canonical.push('e');
        if exp_negative {
            canonical.push('-');
        }
        canonical.push_str(std::str::from_utf8(digits).unwrap_or("0"));
    }

    canonical.parse::<f64>().unwrap_or(0.0)
}

/// Whether `token` contains a decimal point (the processors' test for
/// choosing `to_f` over `to_i`).
pub fn has_fraction(token: &str) -> bool {
    token.contains('.')
}

/// A byte cursor with the two schema lexer conventions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentStyle {
    /// `// ...` and `/* ... */` (proto3, FlatBuffers).
    Slash,
    /// `# ...` (Cap'n Proto).
    Hash,
}

/// A scanner over schema source bytes.
pub struct Lexer<'a> {
    pub input: &'a [u8],
    pub pos: usize,
    pub enc: Enc,
    comments: CommentStyle,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a [u8], enc: Enc, comments: CommentStyle) -> Self {
        Lexer {
            input,
            pos: 0,
            enc,
            comments,
        }
    }

    pub fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    pub fn peek_at(&self, offset: usize) -> Option<u8> {
        self.input.get(self.pos + offset).copied()
    }

    pub fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    pub fn starts_with(&self, text: &[u8]) -> bool {
        self.input[self.pos..].starts_with(text)
    }

    pub fn consume(&mut self, text: &[u8]) -> bool {
        if self.starts_with(text) {
            self.pos += text.len();
            true
        } else {
            false
        }
    }

    pub fn slice(&self, start: usize) -> &'a [u8] {
        &self.input[start..self.pos]
    }

    pub fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if is_space(byte) {
                self.pos += 1;
                continue;
            }
            match self.comments {
                CommentStyle::Slash => {
                    if self.starts_with(b"//") {
                        self.pos += 2;
                        while let Some(b) = self.peek() {
                            self.pos += 1;
                            if b == b'\n' {
                                break;
                            }
                        }
                        continue;
                    }
                    if self.starts_with(b"/*") {
                        if let Some(offset) = self.input[self.pos + 2..]
                            .windows(2)
                            .position(|window| window == b"*/")
                        {
                            self.pos += 2 + offset + 2;
                            continue;
                        }
                        // Unterminated block comment: Parslet fails the
                        // comment rule, so stop without consuming it.
                        break;
                    }
                }
                CommentStyle::Hash => {
                    if byte == b'#' {
                        while let Some(b) = self.peek() {
                            self.pos += 1;
                            if b == b'\n' {
                                break;
                            }
                        }
                        continue;
                    }
                }
            }
            break;
        }
        self.pos > start
    }

    /// `whitespace` (at least one whitespace/comment).
    pub fn skip_ws_required(&mut self) -> bool {
        self.skip_ws()
    }

    /// Parslet `identifier`: `[a-zA-Z_][a-zA-Z0-9_]*`.
    pub fn parse_ident(&mut self) -> Option<String> {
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

    /// Schema `string_literal`: `"` then any bytes except `"` then `"`.
    /// No escape processing (the reference grammars do not escape).
    pub fn parse_string_literal(&mut self) -> Option<&'a [u8]> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        loop {
            let byte = self.peek()?;
            if byte == b'"' {
                let content = &self.input[start..self.pos];
                self.pos += 1;
                return Some(content);
            }
            self.pos += 1;
        }
    }

    /// Parse a keyword with at least one following whitespace/comment.
    pub fn parse_keyword_required(&mut self, keyword: &str) -> bool {
        let save = self.pos;
        if !self.consume(keyword.as_bytes()) {
            return false;
        }
        let before = self.pos;
        self.skip_ws();
        if self.pos == before {
            self.pos = save;
            return false;
        }
        // The keyword must not be a prefix of a longer identifier when the
        // grammar's `identifier` alternative could win; Parslet tries the
        // keyword first only when the following whitespace rule succeeds,
        // which a letter/digit/underscore cannot satisfy.
        true
    }

    pub fn error(&self, message: &str) -> EngineError {
        EngineError::Parse(format!("{message} at byte {}", self.pos))
    }

    /// String value with the lexer's encoding.
    pub fn text(&self, bytes: &[u8]) -> Value {
        Value::Str(bytes.to_vec(), self.enc)
    }

    pub fn text_str(&self, text: &str) -> Value {
        Value::Str(text.as_bytes().to_vec(), self.enc)
    }
}

/// Whether a token is one of the FlatBuffers/proto3 scalar keywords.
pub fn parse_scalar_keyword(token: &str, keywords: &[&str]) -> bool {
    keywords.contains(&token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_to_i_matches_string_to_i() {
        assert_eq!(ruby_to_i("42"), 42);
        assert_eq!(ruby_to_i("010"), 10);
        assert_eq!(ruby_to_i("0x10"), 0);
        assert_eq!(ruby_to_i("-17"), -17);
        assert_eq!(ruby_to_i("+5"), 5);
        assert_eq!(ruby_to_i("3.14"), 3);
        assert_eq!(ruby_to_i("abc"), 0);
        assert_eq!(ruby_to_i(""), 0);
    }

    #[test]
    fn ruby_to_f_matches_string_to_f() {
        assert_eq!(ruby_to_f("3.14"), 3.14);
        assert_eq!(ruby_to_f("3.14f"), 3.14);
        assert_eq!(ruby_to_f("3f"), 3.0);
        assert_eq!(ruby_to_f(".5"), 0.5);
        assert_eq!(ruby_to_f("1."), 1.0);
        assert_eq!(ruby_to_f("1e3"), 1000.0);
        assert_eq!(ruby_to_f("1e"), 1.0);
        assert_eq!(ruby_to_f("1e+2"), 100.0);
        assert_eq!(ruby_to_f("-2.5"), -2.5);
        assert_eq!(ruby_to_f("1E-3"), 0.001);
        assert_eq!(ruby_to_f("1e400"), f64::INFINITY);
    }

    #[test]
    fn lexer_skips_configured_comments_only() {
        let mut slash = Lexer::new(b" // one\n /* two */ x", Enc::Utf8, CommentStyle::Slash);
        assert!(slash.skip_ws());
        assert_eq!(slash.parse_ident().as_deref(), Some("x"));

        let mut hash = Lexer::new(b"# one\nx", Enc::Utf8, CommentStyle::Hash);
        assert!(hash.skip_ws());
        assert_eq!(hash.parse_ident().as_deref(), Some("x"));

        let mut slash_with_hash = Lexer::new(b"# not a comment", Enc::Utf8, CommentStyle::Slash);
        assert!(!slash_with_hash.skip_ws());
    }
}
