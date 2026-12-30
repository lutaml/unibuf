//! The proto3 schema parser, a port of
//! `Unibuf::Parsers::Proto3::Grammar` + `Processor`.
//!
//! The output is the same descriptor the Ruby reference models expose
//! (`Unibuf::Models::Schema`), which `NativeBridge.build_proto3_schema`
//! converts into model instances. The grammar's quirks are preserved —
//! e.g. `optional` is not a recognised label and enum values cannot be
//! separated by whitespace — so inputs the reference rejects report a
//! `ParseError` and the Ruby wrapper falls back to the Parslet parser
//! for its exact exception.

use crate::error::EngineError;
use crate::schema_common::{ruby_to_i, CommentStyle, Lexer};
use crate::value::{Enc, RbMap, Value};

pub fn parse(input: &[u8], enc: Enc) -> Result<Value, EngineError> {
    let mut parser = Parser {
        lex: Lexer::new(input, enc, CommentStyle::Slash),
    };
    parser.lex.skip_ws();
    if parser.lex.eof() {
        // The reference grammar parses an empty file to "" and the
        // Processor then fails; reject so the wrapper reproduces it.
        return Err(parser.lex.error("Proto3 schema is empty"));
    }

    let mut schema = SchemaBuilder::default();
    while !parser.lex.eof() {
        if !parser.parse_element(&mut schema) {
            return Err(parser.lex.error("Proto3 schema parse error"));
        }
        parser.lex.skip_ws();
    }
    Ok(schema.into_value(enc))
}

#[derive(Default)]
struct SchemaBuilder {
    syntax: Option<Vec<u8>>,
    package: Option<String>,
    imports: Vec<Vec<u8>>,
    messages: Vec<Message>,
    enums: Vec<EnumDef>,
}

struct Message {
    name: String,
    fields: Vec<FieldDef>,
    nested_messages: Vec<Message>,
}

struct FieldDef {
    name: String,
    field_type: String,
    number: i128,
    label: Option<String>,
    key_type: Option<String>,
    value_type: Option<String>,
}

struct EnumDef {
    name: String,
    values: RbMap,
}

impl SchemaBuilder {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str(
            "syntax",
            match self.syntax {
                // Processor default when no syntax statement.
                None => Value::Str(b"proto3".to_vec(), enc),
                Some(bytes) => Value::Str(bytes, enc),
            },
        );
        map.set_str(
            "package",
            match self.package {
                Some(package) => Value::Str(package.into_bytes(), enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "imports",
            Value::Array(
                self.imports
                    .into_iter()
                    .map(|bytes| Value::Str(bytes, enc))
                    .collect(),
            ),
        );
        map.set_str(
            "messages",
            Value::Array(
                self.messages
                    .into_iter()
                    .map(|m| m.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "enums",
            Value::Array(self.enums.into_iter().map(|e| e.into_value(enc)).collect()),
        );
        Value::Map(map)
    }
}

impl Message {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str(
            "fields",
            Value::Array(self.fields.into_iter().map(|f| f.into_value(enc)).collect()),
        );
        map.set_str(
            "nested_messages",
            Value::Array(
                self.nested_messages
                    .into_iter()
                    .map(|m| m.into_value(enc))
                    .collect(),
            ),
        );
        // The reference grammar never accepts nested enums; the
        // Processor's extractor is therefore always empty.
        map.set_str("nested_enums", Value::Array(Vec::new()));
        Value::Map(map)
    }
}

impl FieldDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str("type", Value::Str(self.field_type.into_bytes(), enc));
        map.set_str("number", Value::Int(self.number));
        map.set_str(
            "label",
            match self.label {
                Some(label) => Value::Str(label.into_bytes(), enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "key_type",
            match self.key_type {
                Some(key_type) => Value::Str(key_type.into_bytes(), enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "value_type",
            match self.value_type {
                Some(value_type) => Value::Str(value_type.into_bytes(), enc),
                None => Value::Nil,
            },
        );
        Value::Map(map)
    }
}

impl EnumDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str("values", Value::Map(self.values));
        Value::Map(map)
    }
}

struct Parser<'a> {
    lex: Lexer<'a>,
}

impl<'a> Parser<'a> {
    fn parse_element(&mut self, schema: &mut SchemaBuilder) -> bool {
        if self.try_syntax(schema) || self.try_package(schema) || self.try_import(schema) {
            return true;
        }
        if let Some(message) = self.try_message_def() {
            schema.messages.push(message);
            return true;
        }
        if let Some(enum_def) = self.try_enum_def() {
            schema.enums.push(enum_def);
            return true;
        }
        false
    }

    fn try_syntax(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.consume(b"syntax") {
            return false;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return false;
        }
        self.lex.skip_ws();
        let Some(version) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return false;
        };
        let version = version.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        if schema.syntax.is_none() {
            schema.syntax = Some(version);
        }
        true
    }

    fn try_package(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.consume(b"package") {
            return false;
        }
        self.lex.skip_ws();
        let Some(first) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        let mut names = vec![first];
        while self.lex.consume(b".") {
            let Some(part) = self.lex.parse_ident() else {
                self.lex.pos = save;
                return false;
            };
            names.push(part);
        }
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        if schema.package.is_none() {
            schema.package = Some(names.join("."));
        }
        true
    }

    fn try_import(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.consume(b"import") {
            return false;
        }
        self.lex.skip_ws();
        let Some(path) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return false;
        };
        let path = path.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        schema.imports.push(path);
        true
    }

    fn try_message_def(&mut self) -> Option<Message> {
        let save = self.lex.pos;
        if !self.lex.consume(b"message") {
            return None;
        }
        if !self.lex.skip_ws_required() {
            self.lex.pos = save;
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let mut fields = Vec::new();
        let mut nested_messages = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            if self.lex.eof() {
                self.lex.pos = save;
                return None;
            }
            if let Some(field) = self.try_field_def() {
                fields.push(field);
                continue;
            }
            if let Some(field) = self.try_map_field() {
                fields.push(field);
                continue;
            }
            if let Some(nested) = self.try_message_def() {
                nested_messages.push(nested);
                self.lex.skip_ws();
                continue;
            }
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(Message {
            name,
            fields,
            nested_messages,
        })
    }

    /// Parse a field type token: the scalar keywords and message types
    /// are both plain identifiers; the reference's prefix/backtracking
    /// choice resolves to the same full identifier token.
    fn parse_field_type(&mut self) -> Option<String> {
        self.lex.parse_ident()
    }

    /// `number`: `[+-]? [0-9]+`.
    fn parse_number_token(&mut self) -> Option<String> {
        let save = self.lex.pos;
        let start = self.lex.pos;
        if matches!(self.lex.peek(), Some(b'+') | Some(b'-')) {
            self.lex.pos += 1;
        }
        let digits_start = self.lex.pos;
        while matches!(self.lex.peek(), Some(b'0'..=b'9')) {
            self.lex.pos += 1;
        }
        if self.lex.pos == digits_start {
            self.lex.pos = save;
            let _ = start;
            return None;
        }
        Some(String::from_utf8_lossy(&self.lex.input[start..self.lex.pos]).into_owned())
    }

    /// `field_def`: `["repeated"] type " " name "=" number ";"`
    fn try_field_def(&mut self) -> Option<FieldDef> {
        let save = self.lex.pos;
        let repeated = self.consume_repeated_label();
        let Some(field_type) = self.parse_field_type() else {
            self.lex.pos = save;
            return None;
        };
        if !self.lex.skip_ws_required() {
            self.lex.pos = save;
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(number_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(FieldDef {
            name,
            field_type,
            number: ruby_to_i(&number_token),
            label: if repeated {
                Some("repeated".to_string())
            } else {
                None
            },
            key_type: None,
            value_type: None,
        })
    }

    /// `(str("repeated") >> whitespace).maybe` — when the label matches
    /// but no whitespace follows, the reference backtracks to no label.
    fn consume_repeated_label(&mut self) -> bool {
        let save = self.lex.pos;
        if !self.lex.consume(b"repeated") {
            return false;
        }
        if self.lex.skip_ws_required() {
            true
        } else {
            self.lex.pos = save;
            false
        }
    }

    /// `map_field`: `map<key, value> name = number;`
    fn try_map_field(&mut self) -> Option<FieldDef> {
        let save = self.lex.pos;
        if !self.lex.consume(b"map") {
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"<") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(key_type) = self.parse_field_type() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b",") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(value_type) = self.parse_field_type() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b">") {
            self.lex.pos = save;
            return None;
        }
        if !self.lex.skip_ws_required() {
            self.lex.pos = save;
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(number_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(FieldDef {
            name,
            field_type: "map".to_string(),
            number: ruby_to_i(&number_token),
            label: None,
            key_type: Some(key_type),
            value_type: Some(value_type),
        })
    }

    /// `enum_def`: `enum Name { A = 0; B = 1; }` — the grammar only
    /// allows whitespace before the first value and after the last.
    fn try_enum_def(&mut self) -> Option<EnumDef> {
        let save = self.lex.pos;
        if !self.lex.consume(b"enum") {
            return None;
        }
        if !self.lex.skip_ws_required() {
            self.lex.pos = save;
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let mut values = RbMap::default();
        loop {
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let entry = self.lex.pos;
            if let Some((value_name, number)) = self.try_enum_value() {
                values.set_str(value_name, Value::Int(number));
            } else {
                self.lex.pos = entry;
                break;
            }
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(EnumDef { name, values })
    }

    fn try_enum_value(&mut self) -> Option<(String, i128)> {
        let save = self.lex.pos;
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(number_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some((name, ruby_to_i(&number_token)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(source: &str) -> Value {
        parse(source.as_bytes(), Enc::Utf8).expect("schema should parse")
    }

    fn str_value(value: &str) -> Value {
        Value::Str(value.as_bytes().to_vec(), Enc::Utf8)
    }

    fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
        match value {
            Value::Map(map) => map.get_str(key).expect("key should exist"),
            _ => panic!("expected a map"),
        }
    }

    #[test]
    fn parses_a_schema_with_package_imports_messages_maps_and_enums() {
        let schema = parse_ok(
            r#"
            syntax = "proto3";
            package google.fonts;
            import "other.proto";
            message Family {
              string name = 1;
              repeated Font fonts = 2;
              map<string, float> overrides = 3;
              message Font { int32 weight = 1; }
            }
            enum Color { RED = 0;GREEN = 1; }
            "#,
        );
        assert_eq!(get(&schema, "syntax"), &str_value("proto3"));
        assert_eq!(get(&schema, "package"), &str_value("google.fonts"));
        assert_eq!(
            get(&schema, "imports"),
            &Value::Array(vec![str_value("other.proto")])
        );

        let Value::Array(messages) = get(&schema, "messages") else {
            panic!("messages array");
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(get(&messages[0], "name"), &str_value("Family"));
        let Value::Array(fields) = get(&messages[0], "fields") else {
            panic!("fields array");
        };
        assert_eq!(fields.len(), 3);
        assert_eq!(get(&fields[0], "name"), &str_value("name"));
        assert_eq!(get(&fields[0], "type"), &str_value("string"));
        assert_eq!(get(&fields[0], "number"), &Value::Int(1));
        assert_eq!(get(&fields[0], "label"), &Value::Nil);
        assert_eq!(get(&fields[1], "label"), &str_value("repeated"));
        assert_eq!(get(&fields[2], "type"), &str_value("map"));
        assert_eq!(get(&fields[2], "key_type"), &str_value("string"));
        assert_eq!(get(&fields[2], "value_type"), &str_value("float"));

        let Value::Array(nested) = get(&messages[0], "nested_messages") else {
            panic!("nested messages");
        };
        assert_eq!(nested.len(), 1);
        assert_eq!(get(&nested[0], "name"), &str_value("Font"));

        let Value::Array(enums) = get(&schema, "enums") else {
            panic!("enums array");
        };
        assert_eq!(enums.len(), 1);
        let Value::Map(values) = get(&enums[0], "values") else {
            panic!("values map");
        };
        assert_eq!(values.get_str("RED"), Some(&Value::Int(0)));
        assert_eq!(values.get_str("GREEN"), Some(&Value::Int(1)));
    }

    #[test]
    fn defaults_syntax_to_proto3() {
        let schema = parse_ok("message M { int32 a = 1; }");
        assert_eq!(get(&schema, "syntax"), &str_value("proto3"));
        assert_eq!(get(&schema, "package"), &Value::Nil);
    }

    #[test]
    fn matches_the_reference_grammar_limitations() {
        // enum values separated by whitespace are rejected by the grammar.
        assert!(parse(b"enum E { A = 0; B = 1; }", Enc::Utf8).is_err());
        // `optional` is not a grammar label.
        assert!(parse(b"message M { optional string a = 1; }", Enc::Utf8).is_err());
        // nested enums are not in message_body.
        assert!(parse(b"message M { enum E { A = 0; } }", Enc::Utf8).is_err());
        // empty input fails in the reference Processor.
        assert!(parse(b"", Enc::Utf8).is_err());
    }
}
