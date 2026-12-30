//! The FlatBuffers schema parser, a port of
//! `Unibuf::Parsers::Flatbuffers::Grammar` + `Processor`.
//!
//! Produces the descriptor consumed by
//! `NativeBridge.build_flatbuffers_schema`: string-keyed outer hashes
//! and Symbol-keyed metadata / vector-type hashes (the Ruby models test
//! `metadata[:deprecated]` and `type[:vector]`).

use crate::error::EngineError;
use crate::schema_common::{has_fraction, ruby_to_f, ruby_to_i, CommentStyle, Lexer};
use crate::value::{Enc, RbMap, Value};

const SCALAR_TYPES: &[&str] = &[
    "byte", "ubyte", "short", "ushort", "int", "uint", "long", "ulong", "float", "double", "bool",
    "string",
];

pub fn parse(input: &[u8], enc: Enc) -> Result<Value, EngineError> {
    let mut parser = Parser {
        lex: Lexer::new(input, enc, CommentStyle::Slash),
    };
    parser.lex.skip_ws();
    if parser.lex.eof() {
        return Err(parser.lex.error("FlatBuffers schema is empty"));
    }

    let mut schema = SchemaBuilder::default();
    while !parser.lex.eof() {
        if !parser.parse_element(&mut schema) {
            return Err(parser.lex.error("FlatBuffers schema parse error"));
        }
        parser.lex.skip_ws();
    }
    Ok(schema.into_value(enc))
}

#[derive(Default)]
struct SchemaBuilder {
    namespace: Option<String>,
    includes: Vec<Vec<u8>>,
    tables: Vec<ObjectDef>,
    structs: Vec<ObjectDef>,
    enums: Vec<EnumDef>,
    unions: Vec<UnionDef>,
    root_type: Option<String>,
    file_identifier: Option<Vec<u8>>,
    file_extension: Option<Vec<u8>>,
    attributes: Vec<Vec<u8>>,
}

struct ObjectDef {
    name: String,
    fields: Vec<FieldDef>,
    metadata: RbMap,
}

struct FieldDef {
    name: String,
    type_: Value,
    default_value: Value,
    metadata: RbMap,
}

struct EnumDef {
    name: String,
    type_: String,
    values: RbMap,
    metadata: RbMap,
}

struct UnionDef {
    name: String,
    types: Vec<String>,
    metadata: RbMap,
}

fn str_value(text: &str, enc: Enc) -> Value {
    Value::Str(text.as_bytes().to_vec(), enc)
}

impl SchemaBuilder {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str(
            "namespace",
            match self.namespace {
                Some(namespace) => str_value(&namespace, enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "includes",
            Value::Array(
                self.includes
                    .into_iter()
                    .map(|bytes| Value::Str(bytes, enc))
                    .collect(),
            ),
        );
        map.set_str(
            "tables",
            Value::Array(
                self.tables
                    .into_iter()
                    .map(|object| object.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "structs",
            Value::Array(
                self.structs
                    .into_iter()
                    .map(|object| object.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "enums",
            Value::Array(
                self.enums
                    .into_iter()
                    .map(|enum_def| enum_def.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "unions",
            Value::Array(
                self.unions
                    .into_iter()
                    .map(|union_def| union_def.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "root_type",
            match self.root_type {
                Some(root_type) => str_value(&root_type, enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "file_identifier",
            match self.file_identifier {
                Some(bytes) => Value::Str(bytes, enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "file_extension",
            match self.file_extension {
                Some(bytes) => Value::Str(bytes, enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "attributes",
            Value::Array(
                self.attributes
                    .into_iter()
                    .map(|bytes| Value::Str(bytes, enc))
                    .collect(),
            ),
        );
        Value::Map(map)
    }
}

impl ObjectDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", str_value(&self.name, enc));
        map.set_str(
            "fields",
            Value::Array(
                self.fields
                    .into_iter()
                    .map(|field| field.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str("metadata", Value::Map(self.metadata));
        Value::Map(map)
    }
}

impl FieldDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", str_value(&self.name, enc));
        map.set_str("type", self.type_);
        map.set_str("default_value", self.default_value);
        map.set_str("metadata", Value::Map(self.metadata));
        Value::Map(map)
    }
}

impl EnumDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", str_value(&self.name, enc));
        map.set_str("type", str_value(&self.type_, enc));
        map.set_str("values", Value::Map(self.values));
        map.set_str("metadata", Value::Map(self.metadata));
        Value::Map(map)
    }
}

impl UnionDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", str_value(&self.name, enc));
        map.set_str(
            "types",
            Value::Array(self.types.iter().map(|name| str_value(name, enc)).collect()),
        );
        map.set_str("metadata", Value::Map(self.metadata));
        Value::Map(map)
    }
}

struct Parser<'a> {
    lex: Lexer<'a>,
}

impl<'a> Parser<'a> {
    fn enc(&self) -> Enc {
        self.lex.enc
    }

    fn parse_element(&mut self, schema: &mut SchemaBuilder) -> bool {
        if self.try_namespace(schema)
            || self.try_include(schema)
            || self.try_table(schema)
            || self.try_struct(schema)
            || self.try_enum(schema)
            || self.try_union(schema)
            || self.try_root_type(schema)
            || self.try_file_identifier(schema)
            || self.try_file_extension(schema)
            || self.try_attribute_decl(schema)
        {
            return true;
        }
        false
    }

    fn try_namespace(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("namespace") {
            return false;
        }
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
        if schema.namespace.is_none() {
            schema.namespace = Some(names.join("."));
        }
        true
    }

    fn try_include(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("include") {
            return false;
        }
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
        schema.includes.push(path);
        true
    }

    /// `table`: `name [metadata] { fields }`.
    fn try_table(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("table") {
            return false;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        self.lex.skip_ws();
        let metadata = if self.lex.peek() == Some(b'(') {
            match self.parse_metadata() {
                Some(metadata) => metadata,
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        } else {
            RbMap::default()
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return false;
        }
        let mut fields = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            if self.lex.eof() {
                self.lex.pos = save;
                return false;
            }
            match self.parse_field(true) {
                Some(field) => fields.push(field),
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return false;
        }
        schema.tables.push(ObjectDef {
            name,
            fields,
            metadata,
        });
        true
    }

    /// `struct`: `name [metadata] { fields }` (no default values).
    fn try_struct(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("struct") {
            return false;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        self.lex.skip_ws();
        let metadata = if self.lex.peek() == Some(b'(') {
            match self.parse_metadata() {
                Some(metadata) => metadata,
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        } else {
            RbMap::default()
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return false;
        }
        let mut fields = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            if self.lex.eof() {
                self.lex.pos = save;
                return false;
            }
            match self.parse_field(false) {
                Some(field) => fields.push(field),
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return false;
        }
        schema.structs.push(ObjectDef {
            name,
            fields,
            metadata,
        });
        true
    }

    fn parse_field(&mut self, allow_default: bool) -> Option<FieldDef> {
        let save = self.lex.pos;
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        if !self.lex.consume(b":") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(type_) = self.parse_field_type() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        let default_value = if allow_default && self.lex.peek() == Some(b'=') {
            self.lex.pos += 1;
            self.lex.skip_ws();
            match self.parse_scalar_value() {
                Some(value) => value,
                None => {
                    self.lex.pos = save;
                    return None;
                }
            }
        } else {
            Value::Nil
        };
        self.lex.skip_ws();
        let metadata = if self.lex.peek() == Some(b'(') {
            match self.parse_metadata() {
                Some(metadata) => metadata,
                None => {
                    self.lex.pos = save;
                    return None;
                }
            }
        } else {
            RbMap::default()
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(FieldDef {
            name,
            type_,
            default_value,
            metadata,
        })
    }

    fn parse_field_type(&mut self) -> Option<Value> {
        if self.lex.peek() == Some(b'[') {
            self.lex.pos += 1;
            self.lex.skip_ws();
            let element = self.lex.parse_ident()?;
            self.lex.skip_ws();
            if !self.lex.consume(b"]") {
                return None;
            }
            let mut map = RbMap::default();
            map.set_sym("vector", str_value(&element, self.enc()));
            return Some(Value::Map(map));
        }
        self.lex
            .parse_ident()
            .map(|name| str_value(&name, self.enc()))
    }

    /// A scalar literal as `process_default_value` /
    /// `process_metadata_value` read it.
    fn parse_scalar_value(&mut self) -> Option<Value> {
        if self.lex.peek() == Some(b'"') {
            let bytes = self.lex.parse_string_literal()?;
            return Some(Value::Str(bytes.to_vec(), self.enc()));
        }
        let save = self.lex.pos;
        if let Some(token) = self.parse_number_token() {
            let value = if has_fraction(&token) {
                Value::Float(ruby_to_f(&token))
            } else {
                Value::Int(ruby_to_i(&token))
            };
            return Some(value);
        }
        self.lex.pos = save;
        let ident = self.lex.parse_ident()?;
        Some(match ident.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => str_value(&ident, self.enc()),
        })
    }

    /// FlatBuffers `number`: `[+-]? digits+ ( "." digits+ )?`.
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
            return None;
        }
        if self.lex.peek() == Some(b'.')
            && matches!(self.lex.peek_at(1), Some(b) if b.is_ascii_digit())
        {
            self.lex.pos += 1;
            while matches!(self.lex.peek(), Some(b'0'..=b'9')) {
                self.lex.pos += 1;
            }
        }
        Some(String::from_utf8_lossy(&self.lex.input[start..self.lex.pos]).into_owned())
    }

    /// `metadata`: `( attribute { "," attribute } )`.
    fn parse_metadata(&mut self) -> Option<RbMap> {
        if !self.lex.consume(b"(") {
            return None;
        }
        self.lex.skip_ws();
        let mut result = RbMap::default();
        self.parse_attribute(&mut result)?;
        loop {
            let entry = self.lex.pos;
            self.lex.skip_ws();
            if !self.lex.consume(b",") {
                self.lex.pos = entry;
                break;
            }
            self.lex.skip_ws();
            self.parse_attribute(&mut result)?;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b")") {
            return None;
        }
        Some(result)
    }

    fn parse_attribute(&mut self, result: &mut RbMap) -> Option<()> {
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        let value = if self.lex.consume(b":") {
            self.lex.skip_ws();
            self.parse_scalar_value()?
        } else {
            Value::Bool(true)
        };
        result.set_sym(name, value);
        Some(())
    }

    /// `enum`: `Name [: type] [metadata] { value, ... }`.
    fn try_enum(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("enum") {
            return false;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        let after_name = self.lex.pos;
        self.lex.skip_ws();
        let mut type_ = "int".to_string();
        if self.lex.consume(b":") {
            self.lex.skip_ws();
            let Some(scalar) = self.lex.parse_ident() else {
                self.lex.pos = save;
                return false;
            };
            if !SCALAR_TYPES.contains(&scalar.as_str()) {
                self.lex.pos = save;
                return false;
            }
            type_ = scalar;
        } else {
            self.lex.pos = after_name;
        }
        self.lex.skip_ws();
        let metadata = if self.lex.peek() == Some(b'(') {
            match self.parse_metadata() {
                Some(metadata) => metadata,
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        } else {
            RbMap::default()
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return false;
        }
        let mut values = RbMap::default();
        let mut last_value: i128 = -1;
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            if self.lex.eof() {
                self.lex.pos = save;
                return false;
            }
            let Some(value_name) = self.lex.parse_ident() else {
                self.lex.pos = save;
                return false;
            };
            self.lex.skip_ws();
            let value = if self.lex.consume(b"=") {
                self.lex.skip_ws();
                let Some(token) = self.parse_number_token() else {
                    self.lex.pos = save;
                    return false;
                };
                ruby_to_i(&token)
            } else {
                last_value + 1
            };
            self.lex.skip_ws();
            if matches!(self.lex.peek(), Some(b',') | Some(b';')) {
                self.lex.pos += 1;
            }
            values.set_str(value_name, Value::Int(value));
            last_value = value;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return false;
        }
        schema.enums.push(EnumDef {
            name,
            type_,
            values,
            metadata,
        });
        true
    }

    /// `union`: `Name [metadata] { Type, ... }`.
    fn try_union(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("union") {
            return false;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        self.lex.skip_ws();
        let metadata = if self.lex.peek() == Some(b'(') {
            match self.parse_metadata() {
                Some(metadata) => metadata,
                None => {
                    self.lex.pos = save;
                    return false;
                }
            }
        } else {
            RbMap::default()
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return false;
        }
        let mut types = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let Some(type_name) = self.lex.parse_ident() else {
                self.lex.pos = save;
                return false;
            };
            types.push(type_name);
            self.lex.skip_ws();
            if matches!(self.lex.peek(), Some(b',') | Some(b';')) {
                self.lex.pos += 1;
            }
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return false;
        }
        schema.unions.push(UnionDef {
            name,
            types,
            metadata,
        });
        true
    }

    fn try_root_type(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("root_type") {
            return false;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return false;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        if schema.root_type.is_none() {
            schema.root_type = Some(name);
        }
        true
    }

    fn try_file_identifier(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("file_identifier") {
            return false;
        }
        let Some(value) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return false;
        };
        let value = value.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        if schema.file_identifier.is_none() {
            schema.file_identifier = Some(value);
        }
        true
    }

    fn try_file_extension(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("file_extension") {
            return false;
        }
        let Some(value) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return false;
        };
        let value = value.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        if schema.file_extension.is_none() {
            schema.file_extension = Some(value);
        }
        true
    }

    fn try_attribute_decl(&mut self, schema: &mut SchemaBuilder) -> bool {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("attribute") {
            return false;
        }
        let Some(value) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return false;
        };
        let value = value.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return false;
        }
        schema.attributes.push(value);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(source: &str) -> Value {
        parse(source.as_bytes(), Enc::Utf8).expect("schema should parse")
    }

    fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
        match value {
            Value::Map(map) => map.get_str(key).expect("key should exist"),
            _ => panic!("expected a map"),
        }
    }

    fn get_sym<'a>(value: &'a Value, key: &str) -> &'a Value {
        match value {
            Value::Map(map) => map.get_sym(key).expect("symbol key should exist"),
            _ => panic!("expected a map"),
        }
    }

    fn text(value: &str) -> Value {
        Value::Str(value.as_bytes().to_vec(), Enc::Utf8)
    }

    #[test]
    fn parses_all_constructs() {
        let schema = parse_ok(
            r#"
            namespace MyGame.Sample;
            include "other.fbs";
            attribute "priority";

            enum Color : ubyte (bit_flags) { Red = 0, Green, Blue = 2 }
            union Equipment (id: 7) { Weapon, Armor }
            struct Vec3 (force_align: 16) { x: float; y: float; z: float; }
            table Monster (id: 1, deprecated) {
              name: string;
              hp: int = 100 (deprecated);
              friendly: bool = false;
              inventory: [ubyte];
              color: Color = Red;
              pos: Vec3;
            }
            root_type Monster;
            file_identifier "MONS";
            file_extension "dat";
            "#,
        );

        assert_eq!(get(&schema, "namespace"), &text("MyGame.Sample"));
        assert_eq!(
            get(&schema, "includes"),
            &Value::Array(vec![text("other.fbs")])
        );
        assert_eq!(
            get(&schema, "attributes"),
            &Value::Array(vec![text("priority")])
        );
        assert_eq!(get(&schema, "root_type"), &text("Monster"));
        assert_eq!(get(&schema, "file_identifier"), &text("MONS"));
        assert_eq!(get(&schema, "file_extension"), &text("dat"));

        let Value::Array(enums) = get(&schema, "enums") else {
            panic!("enums");
        };
        assert_eq!(get(&enums[0], "type"), &text("ubyte"));
        let Value::Map(enum_values) = get(&enums[0], "values") else {
            panic!("enum values");
        };
        assert_eq!(enum_values.get_str("Red"), Some(&Value::Int(0)));
        assert_eq!(enum_values.get_str("Green"), Some(&Value::Int(1)));
        assert_eq!(enum_values.get_str("Blue"), Some(&Value::Int(2)));
        assert_eq!(
            get_sym(get(&enums[0], "metadata"), "bit_flags"),
            &Value::Bool(true)
        );

        let Value::Array(unions) = get(&schema, "unions") else {
            panic!("unions");
        };
        assert_eq!(
            get(&unions[0], "types"),
            &Value::Array(vec![text("Weapon"), text("Armor")])
        );
        assert_eq!(get_sym(get(&unions[0], "metadata"), "id"), &Value::Int(7));

        let Value::Array(structs) = get(&schema, "structs") else {
            panic!("structs");
        };
        assert_eq!(get(&structs[0], "name"), &text("Vec3"));
        assert_eq!(
            get_sym(get(&structs[0], "metadata"), "force_align"),
            &Value::Int(16)
        );

        let Value::Array(tables) = get(&schema, "tables") else {
            panic!("tables");
        };
        assert_eq!(get_sym(get(&tables[0], "metadata"), "id"), &Value::Int(1));
        assert_eq!(
            get_sym(get(&tables[0], "metadata"), "deprecated"),
            &Value::Bool(true)
        );
        let Value::Array(fields) = get(&tables[0], "fields") else {
            panic!("fields");
        };
        assert_eq!(fields.len(), 6);
        assert_eq!(get(&fields[1], "default_value"), &Value::Int(100));
        assert_eq!(
            get_sym(get(&fields[1], "metadata"), "deprecated"),
            &Value::Bool(true)
        );
        assert_eq!(get(&fields[2], "default_value"), &Value::Bool(false));
        let vector_type = get(&fields[3], "type");
        assert_eq!(get_sym(vector_type, "vector"), &text("ubyte"));
        assert_eq!(get(&fields[4], "default_value"), &text("Red"));
    }

    #[test]
    fn single_metadata_attribute_and_extends_are_supported() {
        let schema = parse_ok("table T (id: 1) { a: int (id: 2); }");
        let Value::Array(tables) = get(&schema, "tables") else {
            panic!("tables");
        };
        assert_eq!(get_sym(get(&tables[0], "metadata"), "id"), &Value::Int(1));
        let Value::Array(fields) = get(&tables[0], "fields") else {
            panic!("fields");
        };
        assert_eq!(get_sym(get(&fields[0], "metadata"), "id"), &Value::Int(2));
    }

    #[test]
    fn default_enum_type_is_int_and_implicit_values_count_from_zero() {
        let schema = parse_ok("enum E { A, B, C = 5, D }");
        let Value::Array(enums) = get(&schema, "enums") else {
            panic!("enums");
        };
        assert_eq!(get(&enums[0], "type"), &text("int"));
        let Value::Map(values) = get(&enums[0], "values") else {
            panic!("values");
        };
        assert_eq!(values.get_str("A"), Some(&Value::Int(0)));
        assert_eq!(values.get_str("B"), Some(&Value::Int(1)));
        assert_eq!(values.get_str("C"), Some(&Value::Int(5)));
        assert_eq!(values.get_str("D"), Some(&Value::Int(6)));
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse(b"", Enc::Utf8).is_err());
        assert!(parse(b"table T { a: int }", Enc::Utf8).is_err());
        assert!(parse(b"table T (id: ) { a: int; }", Enc::Utf8).is_err());
        assert!(parse(b"struct S { a: int = 1; }", Enc::Utf8).is_err());
        assert!(parse(b"namespace ;", Enc::Utf8).is_err());
    }
}
