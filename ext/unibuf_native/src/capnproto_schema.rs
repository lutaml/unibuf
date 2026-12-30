//! The Cap'n Proto schema parser, a port of
//! `Unibuf::Parsers::Capnproto::Grammar` + `Processor`.
//!
//! The descriptor mirrors the Ruby models: symbol-keyed hashes for
//! usings, method params/results, annotations and constants (the Ruby
//! models and specs read them with symbols), `{ generic: "List",
//! element_type: ... }` type hashes, and String-keyed hashes elsewhere.

use crate::error::EngineError;
use crate::schema_common::{has_fraction, ruby_to_f, ruby_to_i, CommentStyle, Lexer};
use crate::value::{Enc, RbMap, Value};

pub fn parse(input: &[u8], enc: Enc) -> Result<Value, EngineError> {
    let mut parser = Parser {
        lex: Lexer::new(input, enc, CommentStyle::Hash),
    };
    parser.lex.skip_ws();
    if parser.lex.eof() {
        return Err(parser.lex.error("Cap'n Proto schema is empty"));
    }

    let mut schema = SchemaBuilder::default();
    while !parser.lex.eof() {
        if !parser.parse_element(&mut schema) {
            return Err(parser.lex.error("Cap'n Proto schema parse error"));
        }
        parser.lex.skip_ws();
    }
    Ok(schema.into_value(enc))
}

#[derive(Default)]
struct SchemaBuilder {
    file_id: Option<String>,
    usings: Vec<Using>,
    structs: Vec<StructDef>,
    enums: Vec<EnumDef>,
    interfaces: Vec<InterfaceDef>,
    constants: Vec<Constant>,
}

struct Using {
    alias: String,
    import_path: Vec<u8>,
}

struct Annotation {
    name: String,
    value: Value,
}

struct Constant {
    name: String,
    type_: TypeValue,
    value: Value,
}

#[derive(Clone)]
enum TypeValue {
    Named(String),
    Generic(Box<TypeValue>),
}

impl TypeValue {
    fn into_value(self, enc: Enc) -> Value {
        match self {
            TypeValue::Named(name) => Value::Str(name.into_bytes(), enc),
            TypeValue::Generic(element) => {
                let mut map = RbMap::default();
                map.set_sym("generic", Value::Str(b"List".to_vec(), enc));
                map.set_sym("element_type", element.into_value(enc));
                Value::Map(map)
            }
        }
    }
}

struct FieldDef {
    name: String,
    ordinal: i128,
    type_: TypeValue,
    default_value: Value,
}

impl FieldDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str("ordinal", Value::Int(self.ordinal));
        map.set_str("type", self.type_.into_value(enc));
        map.set_str("default_value", self.default_value);
        Value::Map(map)
    }
}

struct UnionDef {
    fields: Vec<FieldDef>,
}

struct GroupDef {
    name: String,
    ordinal: i128,
    fields: Vec<FieldDef>,
}

struct StructDef {
    name: String,
    fields: Vec<FieldDef>,
    unions: Vec<UnionDef>,
    groups: Vec<GroupDef>,
    nested_structs: Vec<StructDef>,
    nested_enums: Vec<EnumDef>,
    nested_interfaces: Vec<InterfaceDef>,
    annotations: Vec<Annotation>,
}

struct EnumDef {
    name: String,
    values: RbMap,
    annotations: Vec<Annotation>,
}

struct Param {
    name: String,
    type_: TypeValue,
}

struct MethodDef {
    name: String,
    ordinal: i128,
    params: Vec<Param>,
    results: Vec<Param>,
}

struct InterfaceDef {
    name: String,
    methods: Vec<MethodDef>,
    annotations: Vec<Annotation>,
}

fn annotation_list(annotations: Vec<Annotation>, enc: Enc) -> Value {
    Value::Array(
        annotations
            .into_iter()
            .map(|annotation| {
                let mut map = RbMap::default();
                map.set_sym("name", Value::Str(annotation.name.into_bytes(), enc));
                map.set_sym("value", annotation.value);
                Value::Map(map)
            })
            .collect(),
    )
}

fn param_list(params: Vec<Param>, enc: Enc) -> Value {
    Value::Array(
        params
            .into_iter()
            .map(|param| {
                let mut map = RbMap::default();
                map.set_sym("name", Value::Str(param.name.into_bytes(), enc));
                map.set_sym("type", param.type_.into_value(enc));
                Value::Map(map)
            })
            .collect(),
    )
}

impl StructDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str(
            "fields",
            Value::Array(
                self.fields
                    .into_iter()
                    .map(|field| field.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "unions",
            Value::Array(
                self.unions
                    .into_iter()
                    .map(|union_def| {
                        let mut map = RbMap::default();
                        map.set_str(
                            "fields",
                            Value::Array(
                                union_def
                                    .fields
                                    .into_iter()
                                    .map(|field| field.into_value(enc))
                                    .collect(),
                            ),
                        );
                        Value::Map(map)
                    })
                    .collect(),
            ),
        );
        map.set_str(
            "groups",
            Value::Array(
                self.groups
                    .into_iter()
                    .map(|group| {
                        let mut map = RbMap::default();
                        map.set_str("name", Value::Str(group.name.into_bytes(), enc));
                        map.set_str("ordinal", Value::Int(group.ordinal));
                        map.set_str(
                            "fields",
                            Value::Array(
                                group
                                    .fields
                                    .into_iter()
                                    .map(|field| field.into_value(enc))
                                    .collect(),
                            ),
                        );
                        Value::Map(map)
                    })
                    .collect(),
            ),
        );
        map.set_str(
            "nested_structs",
            Value::Array(
                self.nested_structs
                    .into_iter()
                    .map(|nested| nested.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "nested_enums",
            Value::Array(
                self.nested_enums
                    .into_iter()
                    .map(|nested| nested.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "nested_interfaces",
            Value::Array(
                self.nested_interfaces
                    .into_iter()
                    .map(|nested| nested.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str("annotations", annotation_list(self.annotations, enc));
        Value::Map(map)
    }
}

impl EnumDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str("values", Value::Map(self.values));
        map.set_str("annotations", annotation_list(self.annotations, enc));
        Value::Map(map)
    }
}

impl InterfaceDef {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str("name", Value::Str(self.name.into_bytes(), enc));
        map.set_str(
            "methods",
            Value::Array(
                self.methods
                    .into_iter()
                    .map(|method| {
                        let mut map = RbMap::default();
                        map.set_str("name", Value::Str(method.name.into_bytes(), enc));
                        map.set_str("ordinal", Value::Int(method.ordinal));
                        map.set_str("params", param_list(method.params, enc));
                        map.set_str("results", param_list(method.results, enc));
                        Value::Map(map)
                    })
                    .collect(),
            ),
        );
        map.set_str("annotations", annotation_list(self.annotations, enc));
        Value::Map(map)
    }
}

impl SchemaBuilder {
    fn into_value(self, enc: Enc) -> Value {
        let mut map = RbMap::default();
        map.set_str(
            "file_id",
            match self.file_id {
                Some(file_id) => Value::Str(file_id.into_bytes(), enc),
                None => Value::Nil,
            },
        );
        map.set_str(
            "usings",
            Value::Array(
                self.usings
                    .into_iter()
                    .map(|using| {
                        let mut map = RbMap::default();
                        map.set_sym("alias", Value::Str(using.alias.into_bytes(), enc));
                        map.set_sym("import_path", Value::Str(using.import_path, enc));
                        Value::Map(map)
                    })
                    .collect(),
            ),
        );
        map.set_str(
            "structs",
            Value::Array(
                self.structs
                    .into_iter()
                    .map(|struct_def| struct_def.into_value(enc))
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
            "interfaces",
            Value::Array(
                self.interfaces
                    .into_iter()
                    .map(|interface| interface.into_value(enc))
                    .collect(),
            ),
        );
        map.set_str(
            "constants",
            Value::Array(
                self.constants
                    .into_iter()
                    .map(|constant| {
                        let mut map = RbMap::default();
                        map.set_sym("name", Value::Str(constant.name.into_bytes(), enc));
                        map.set_sym("type", constant.type_.into_value(enc));
                        map.set_sym("value", constant.value);
                        Value::Map(map)
                    })
                    .collect(),
            ),
        );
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
        if self.lex.peek() == Some(b'@') {
            return match self.parse_file_id() {
                Some(file_id) => {
                    if schema.file_id.is_none() {
                        schema.file_id = Some(file_id);
                    }
                    true
                }
                None => false,
            };
        }
        if let Some(using) = self.try_using() {
            schema.usings.push(using);
            return true;
        }
        if let Some(constant) = self.try_const() {
            schema.constants.push(constant);
            return true;
        }
        if let Some(struct_def) = self.try_struct_def() {
            schema.structs.push(struct_def);
            return true;
        }
        if let Some(enum_def) = self.try_enum_def() {
            schema.enums.push(enum_def);
            return true;
        }
        if let Some(interface) = self.try_interface_def() {
            schema.interfaces.push(interface);
            return true;
        }
        false
    }

    /// `@0xHEX;` — the raw token (including `0x`) is kept.
    fn parse_file_id(&mut self) -> Option<String> {
        let save = self.lex.pos;
        if !self.lex.consume(b"@") {
            return None;
        }
        if !self.lex.starts_with(b"0x") {
            self.lex.pos = save;
            return None;
        }
        let start = self.lex.pos;
        self.lex.pos += 2;
        let digits_start = self.lex.pos;
        while matches!(self.lex.peek(), Some(b) if b.is_ascii_hexdigit()) {
            self.lex.pos += 1;
        }
        if self.lex.pos == digits_start {
            self.lex.pos = save;
            return None;
        }
        let token = String::from_utf8_lossy(&self.lex.input[start..self.lex.pos]).into_owned();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(token)
    }

    fn try_using(&mut self) -> Option<Using> {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("using") {
            return None;
        }
        let Some(alias) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.parse_keyword_required("import") {
            self.lex.pos = save;
            return None;
        }
        let Some(path) = self.lex.parse_string_literal() else {
            self.lex.pos = save;
            return None;
        };
        let path = path.to_vec();
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(Using {
            alias,
            import_path: path,
        })
    }

    fn try_const(&mut self) -> Option<Constant> {
        let save = self.lex.pos;
        if !self.lex.parse_keyword_required("const") {
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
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
        if !self.lex.consume(b"=") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(value) = self.parse_scalar_value() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(Constant { name, type_, value })
    }

    fn parse_annotations(&mut self) -> Vec<Annotation> {
        let mut annotations = Vec::new();
        while self.lex.peek() == Some(b'$') {
            let save = self.lex.pos;
            match self.parse_annotation() {
                Some(annotation) => {
                    annotations.push(annotation);
                    self.lex.skip_ws();
                }
                None => {
                    self.lex.pos = save;
                    break;
                }
            }
        }
        annotations
    }

    /// `$name` or `$name(value)` — no whitespace between `$`, name and `(`.
    fn parse_annotation(&mut self) -> Option<Annotation> {
        let save = self.lex.pos;
        if !self.lex.consume(b"$") {
            return None;
        }
        let Some(name) = self.lex.parse_ident() else {
            self.lex.pos = save;
            return None;
        };
        let value = if self.lex.peek() == Some(b'(') {
            self.lex.pos += 1;
            self.lex.skip_ws();
            let Some(value) = self.parse_scalar_value() else {
                self.lex.pos = save;
                return None;
            };
            self.lex.skip_ws();
            if !self.lex.consume(b")") {
                self.lex.pos = save;
                return None;
            }
            value
        } else {
            Value::Bool(true)
        };
        Some(Annotation { name, value })
    }

    fn try_struct_def(&mut self) -> Option<StructDef> {
        let save = self.lex.pos;
        let annotations = self.parse_annotations();
        if !self.lex.parse_keyword_required("struct") {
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
        let mut struct_def = StructDef {
            name,
            fields: Vec::new(),
            unions: Vec::new(),
            groups: Vec::new(),
            nested_structs: Vec::new(),
            nested_enums: Vec::new(),
            nested_interfaces: Vec::new(),
            annotations,
        };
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
                struct_def.fields.push(field);
                continue;
            }
            if let Some(union_def) = self.try_union_def() {
                struct_def.unions.push(union_def);
                continue;
            }
            if let Some(group) = self.try_group_def() {
                struct_def.groups.push(group);
                continue;
            }
            if let Some(nested) = self.try_struct_def() {
                struct_def.nested_structs.push(nested);
                continue;
            }
            if let Some(nested) = self.try_enum_def() {
                struct_def.nested_enums.push(nested);
                continue;
            }
            if let Some(nested) = self.try_interface_def() {
                struct_def.nested_interfaces.push(nested);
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
        Some(struct_def)
    }

    fn try_union_def(&mut self) -> Option<UnionDef> {
        let save = self.lex.pos;
        if !self.lex.consume(b"union") {
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return None;
        }
        let mut fields = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let Some(field) = self.try_field_def() else {
                self.lex.pos = save;
                return None;
            };
            fields.push(field);
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(UnionDef { fields })
    }

    fn try_group_def(&mut self) -> Option<GroupDef> {
        let save = self.lex.pos;
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        if !self.lex.consume(b"@") {
            self.lex.pos = save;
            return None;
        }
        let Some(ordinal_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b":group") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"{") {
            self.lex.pos = save;
            return None;
        }
        let mut fields = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let Some(field) = self.try_field_def() else {
                self.lex.pos = save;
                return None;
            };
            fields.push(field);
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(GroupDef {
            name,
            ordinal: ruby_to_i(&ordinal_token),
            fields,
        })
    }

    fn try_enum_def(&mut self) -> Option<EnumDef> {
        let save = self.lex.pos;
        let annotations = self.parse_annotations();
        if !self.lex.parse_keyword_required("enum") {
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
        let mut values = RbMap::default();
        let mut count = 0usize;
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let entry = self.lex.pos;
            let Some(value_name) = self.lex.parse_ident() else {
                self.lex.pos = save;
                return None;
            };
            self.lex.skip_ws();
            if !self.lex.consume(b"@") {
                self.lex.pos = save;
                return None;
            }
            let Some(ordinal_token) = self.parse_number_token() else {
                self.lex.pos = save;
                return None;
            };
            self.lex.skip_ws();
            if !self.lex.consume(b";") {
                self.lex.pos = save;
                return None;
            }
            let _ = entry;
            values.set_str(value_name, Value::Int(ruby_to_i(&ordinal_token)));
            count += 1;
        }
        if count == 0 {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(EnumDef {
            name,
            values,
            annotations,
        })
    }

    fn try_interface_def(&mut self) -> Option<InterfaceDef> {
        let save = self.lex.pos;
        let annotations = self.parse_annotations();
        if !self.lex.parse_keyword_required("interface") {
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
        let mut methods = Vec::new();
        loop {
            self.lex.skip_ws();
            if self.lex.peek() == Some(b'}') {
                break;
            }
            let Some(method) = self.try_method_def() else {
                self.lex.pos = save;
                return None;
            };
            methods.push(method);
        }
        self.lex.skip_ws();
        if !self.lex.consume(b"}") {
            self.lex.pos = save;
            return None;
        }
        Some(InterfaceDef {
            name,
            methods,
            annotations,
        })
    }

    fn try_method_def(&mut self) -> Option<MethodDef> {
        let save = self.lex.pos;
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        if !self.lex.consume(b"@") {
            self.lex.pos = save;
            return None;
        }
        let Some(ordinal_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b"(") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let Some(params) = self.parse_param_list() else {
            self.lex.pos = save;
            return None;
        };
        self.lex.skip_ws();
        if !self.lex.consume(b")") {
            self.lex.pos = save;
            return None;
        }
        self.lex.skip_ws();
        let mut results = Vec::new();
        if self.lex.consume(b"->") {
            self.lex.skip_ws();
            if !self.lex.consume(b"(") {
                self.lex.pos = save;
                return None;
            }
            self.lex.skip_ws();
            let Some(parsed) = self.parse_param_list() else {
                self.lex.pos = save;
                return None;
            };
            results = parsed;
            self.lex.skip_ws();
            if !self.lex.consume(b")") {
                self.lex.pos = save;
                return None;
            }
        }
        self.lex.skip_ws();
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(MethodDef {
            name,
            ordinal: ruby_to_i(&ordinal_token),
            params,
            results,
        })
    }

    fn parse_param_list(&mut self) -> Option<Vec<Param>> {
        if self.lex.peek() == Some(b')') {
            return Some(Vec::new());
        }
        let mut params = Vec::new();
        params.push(self.parse_param()?);
        loop {
            let entry = self.lex.pos;
            self.lex.skip_ws();
            if !self.lex.consume(b",") {
                self.lex.pos = entry;
                break;
            }
            self.lex.skip_ws();
            let Some(param) = self.parse_param() else {
                self.lex.pos = entry;
                break;
            };
            params.push(param);
        }
        Some(params)
    }

    fn parse_param(&mut self) -> Option<Param> {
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
        Some(Param { name, type_ })
    }

    fn try_field_def(&mut self) -> Option<FieldDef> {
        let save = self.lex.pos;
        let name = self.lex.parse_ident()?;
        self.lex.skip_ws();
        if !self.lex.consume(b"@") {
            self.lex.pos = save;
            return None;
        }
        let Some(ordinal_token) = self.parse_number_token() else {
            self.lex.pos = save;
            return None;
        };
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
        let default_value = if self.lex.peek() == Some(b'=') {
            self.lex.pos += 1;
            self.lex.skip_ws();
            match self.parse_default_value() {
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
        if !self.lex.consume(b";") {
            self.lex.pos = save;
            return None;
        }
        Some(FieldDef {
            name,
            ordinal: ruby_to_i(&ordinal_token),
            type_,
            default_value,
        })
    }

    /// `field_type`: `List(field_type)` or a primitive / user identifier.
    fn parse_field_type(&mut self) -> Option<TypeValue> {
        let save = self.lex.pos;
        if self.lex.consume(b"List") {
            self.lex.skip_ws();
            if self.lex.consume(b"(") {
                self.lex.skip_ws();
                let inner = self.parse_field_type()?;
                self.lex.skip_ws();
                if !self.lex.consume(b")") {
                    self.lex.pos = save;
                    return None;
                }
                return Some(TypeValue::Generic(Box::new(inner)));
            }
            self.lex.pos = save;
        }
        let name = self.lex.parse_ident()?;
        Some(TypeValue::Named(name))
    }

    /// `number`: `0xHEX` or `[+-]? digits+ ( "." digits+ )?`.
    fn parse_number_token(&mut self) -> Option<String> {
        let save = self.lex.pos;
        let start = self.lex.pos;
        if self.lex.starts_with(b"0x")
            && matches!(self.lex.peek_at(2), Some(b) if b.is_ascii_hexdigit())
        {
            self.lex.pos += 2;
            while matches!(self.lex.peek(), Some(b) if b.is_ascii_hexdigit()) {
                self.lex.pos += 1;
            }
            return Some(
                String::from_utf8_lossy(&self.lex.input[start..self.lex.pos]).into_owned(),
            );
        }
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

    /// The `include?(".") ? to_f : to_i` processors use for numbers.
    fn number_value(&self, token: &str) -> Value {
        if has_fraction(token) {
            Value::Float(ruby_to_f(token))
        } else {
            Value::Int(ruby_to_i(token))
        }
    }

    /// `number | bool_literal | string_literal | identifier`.
    fn parse_scalar_value(&mut self) -> Option<Value> {
        if self.lex.peek() == Some(b'"') {
            let bytes = self.lex.parse_string_literal()?;
            return Some(Value::Str(bytes.to_vec(), self.enc()));
        }
        let save = self.lex.pos;
        if let Some(token) = self.parse_number_token() {
            return Some(self.number_value(&token));
        }
        self.lex.pos = save;
        let ident = self.lex.parse_ident()?;
        Some(match ident.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::Str(ident.into_bytes(), self.enc()),
        })
    }

    /// `number | bool_literal | string_literal` (no identifier).
    fn parse_default_value(&mut self) -> Option<Value> {
        if self.lex.peek() == Some(b'"') {
            let bytes = self.lex.parse_string_literal()?;
            return Some(Value::Str(bytes.to_vec(), self.enc()));
        }
        let save = self.lex.pos;
        if let Some(token) = self.parse_number_token() {
            return Some(self.number_value(&token));
        }
        self.lex.pos = save;
        let ident = self.lex.parse_ident()?;
        match ident.as_str() {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => {
                self.lex.pos = save;
                None
            }
        }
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
            @0x9eb32e19f86ee174;
            using Foo = import "foo.capnp";

            const maxSize :UInt32 = 100;
            const greeting :Text = "Hello";
            const flag :Bool = true;

            struct Person {
              id @0 :UInt32;
              name @1 :Text = "anon";
              scores @2 :List(UInt32);
              phone @3 :PhoneNumber;
              active @4 :Bool = true;
              ratio @5 :Float64 = 1.5;

              union {
                text @6 :Text;
                number @7 :Int32;
              }

              meta @8 :group {
                key @0 :Text;
                value @1 :Int32;
              }

              struct PhoneNumber {
                number @0 :Text;
                type @1 :Type;
                enum Type {
                  mobile @0;
                  home @1;
                }
              }
              enum Status {
                active @0;
                inactive @5;
              }
              interface Callback {
                call @0 (x :Int32) -> (y :Text);
              }
            }

            $ann $tag("v1") interface Service {
              ping @0 (message :Text) -> (ok :Bool);
              add @1 (a :Int32, b :Int32) -> (result :Int32);
            }

            enum Color {
              red @0;
              green @1;
            }
            "#,
        );

        assert_eq!(get(&schema, "file_id"), &text("0x9eb32e19f86ee174"));
        let Value::Array(usings) = get(&schema, "usings") else {
            panic!("usings");
        };
        assert_eq!(get_sym(&usings[0], "alias"), &text("Foo"));
        assert_eq!(get_sym(&usings[0], "import_path"), &text("foo.capnp"));

        let Value::Array(constants) = get(&schema, "constants") else {
            panic!("constants");
        };
        assert_eq!(constants.len(), 3);
        assert_eq!(get_sym(&constants[0], "name"), &text("maxSize"));
        assert_eq!(get_sym(&constants[0], "type"), &text("UInt32"));
        assert_eq!(get_sym(&constants[0], "value"), &Value::Int(100));
        assert_eq!(get_sym(&constants[1], "value"), &text("Hello"));
        assert_eq!(get_sym(&constants[2], "value"), &Value::Bool(true));

        let Value::Array(structs) = get(&schema, "structs") else {
            panic!("structs");
        };
        assert_eq!(structs.len(), 1);
        let person = &structs[0];
        assert_eq!(get(person, "name"), &text("Person"));
        let Value::Array(fields) = get(person, "fields") else {
            panic!("fields");
        };
        assert_eq!(fields.len(), 6);
        assert_eq!(get(&fields[0], "ordinal"), &Value::Int(0));
        assert_eq!(get(&fields[0], "type"), &text("UInt32"));
        assert_eq!(get(&fields[0], "default_value"), &Value::Nil);
        assert_eq!(get(&fields[1], "default_value"), &text("anon"));
        let generic = get(&fields[2], "type");
        assert_eq!(get_sym(generic, "generic"), &text("List"));
        assert_eq!(get_sym(generic, "element_type"), &text("UInt32"));
        assert_eq!(get(&fields[4], "default_value"), &Value::Bool(true));
        assert_eq!(get(&fields[5], "default_value"), &Value::Float(1.5));

        let Value::Array(unions) = get(person, "unions") else {
            panic!("unions");
        };
        let Value::Array(union_fields) = get(&unions[0], "fields") else {
            panic!("union fields");
        };
        assert_eq!(union_fields.len(), 2);
        assert_eq!(get(&union_fields[0], "name"), &text("text"));

        let Value::Array(groups) = get(person, "groups") else {
            panic!("groups");
        };
        assert_eq!(get(&groups[0], "name"), &text("meta"));
        assert_eq!(get(&groups[0], "ordinal"), &Value::Int(8));
        let Value::Array(group_fields) = get(&groups[0], "fields") else {
            panic!("group fields");
        };
        assert_eq!(group_fields.len(), 2);

        let Value::Array(nested_structs) = get(person, "nested_structs") else {
            panic!("nested structs");
        };
        assert_eq!(get(&nested_structs[0], "name"), &text("PhoneNumber"));
        let Value::Array(phone_enums) = get(&nested_structs[0], "nested_enums") else {
            panic!("nested enums");
        };
        assert_eq!(get(&phone_enums[0], "name"), &text("Type"));
        let Value::Array(nested_enums) = get(person, "nested_enums") else {
            panic!("nested enums");
        };
        assert_eq!(get(&nested_enums[0], "name"), &text("Status"));
        let Value::Array(nested_interfaces) = get(person, "nested_interfaces") else {
            panic!("nested interfaces");
        };
        assert_eq!(get(&nested_interfaces[0], "name"), &text("Callback"));

        let Value::Array(interfaces) = get(&schema, "interfaces") else {
            panic!("interfaces");
        };
        assert_eq!(interfaces.len(), 1);
        assert_eq!(get(&interfaces[0], "name"), &text("Service"));
        let Value::Array(annotations) = get(&interfaces[0], "annotations") else {
            panic!("annotations");
        };
        assert_eq!(annotations.len(), 2);
        assert_eq!(get_sym(&annotations[0], "name"), &text("ann"));
        assert_eq!(get_sym(&annotations[0], "value"), &Value::Bool(true));
        assert_eq!(get_sym(&annotations[1], "name"), &text("tag"));
        assert_eq!(get_sym(&annotations[1], "value"), &text("v1"));
        let Value::Array(methods) = get(&interfaces[0], "methods") else {
            panic!("methods");
        };
        assert_eq!(methods.len(), 2);
        let Value::Array(params) = get(&methods[0], "params") else {
            panic!("params");
        };
        assert_eq!(params.len(), 1);
        assert_eq!(get_sym(&params[0], "name"), &text("message"));
        let Value::Array(results) = get(&methods[0], "results") else {
            panic!("results");
        };
        assert_eq!(get_sym(&results[0], "type"), &text("Bool"));

        let Value::Array(enums) = get(&schema, "enums") else {
            panic!("enums");
        };
        assert_eq!(enums.len(), 1);
        let Value::Map(values) = get(&enums[0], "values") else {
            panic!("values");
        };
        assert_eq!(values.get_str("red"), Some(&Value::Int(0)));
        assert_eq!(values.get_str("green"), Some(&Value::Int(1)));
    }

    #[test]
    fn nested_generics_are_recursive() {
        let schema = parse_ok("struct S { x @0 :List(List(Text)); }");
        let Value::Array(structs) = get(&schema, "structs") else {
            panic!("structs");
        };
        let Value::Array(fields) = get(&structs[0], "fields") else {
            panic!("fields");
        };
        let outer = get(&fields[0], "type");
        assert_eq!(get_sym(outer, "generic"), &text("List"));
        let inner = get_sym(outer, "element_type");
        assert_eq!(get_sym(inner, "generic"), &text("List"));
        assert_eq!(get_sym(inner, "element_type"), &text("Text"));
    }

    #[test]
    fn matches_hex_and_ordinal_number_semantics() {
        let schema = parse_ok("struct S { x @0x10 :Text; y @1 :Int32 = 0x10; }");
        let Value::Array(structs) = get(&schema, "structs") else {
            panic!("structs");
        };
        let Value::Array(fields) = get(&structs[0], "fields") else {
            panic!("fields");
        };
        // Ruby `"0x10".to_i` is 0; the Processor calls `to_s.to_i`.
        assert_eq!(get(&fields[0], "ordinal"), &Value::Int(0));
        assert_eq!(get(&fields[1], "default_value"), &Value::Int(0));
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse(b"", Enc::Utf8).is_err());
        assert!(parse(b"struct S { a @0 :Text }", Enc::Utf8).is_err());
        assert!(parse(b"@abc;", Enc::Utf8).is_err());
        assert!(parse(b"enum E {}", Enc::Utf8).is_err());
        assert!(parse(b"// not a comment\nstruct S { a @0 :Text; }", Enc::Utf8).is_err());
        // Empty structs are valid in the reference grammar.
        assert!(parse(b"struct S {}", Enc::Utf8).is_ok());
    }
}
