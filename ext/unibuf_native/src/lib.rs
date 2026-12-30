//! Magnus binding: unibuf's parsers, serializers and validators as a
//! native Ruby extension. `require "unibuf/unibuf_native"` defines
//! `UNIBUF::Native` with module functions mirroring the Ruby entry
//! points:
//!
//! | Ruby | `UNIBUF::Native` |
//! |---|---|
//! | `Parsers::Textproto::Parser#parse` | `parse_textproto` |
//! | `Unibuf.parse_schema` | `parse_proto3_schema` |
//! | `Unibuf.parse_flatbuffers_schema` | `parse_flatbuffers_schema` |
//! | `Unibuf.parse_capnproto_schema` | `parse_capnproto_schema` |
//! | `Parsers::Binary::WireFormatParser#parse` | `parse_binary` |
//! | `Serializers::BinarySerializer#serialize` | `serialize_binary` |
//! | `Parsers::Flatbuffers::BinaryParser#parse` | `parse_flatbuffers` |
//! | `Serializers::Flatbuffers::BinarySerializer#serialize` | `serialize_flatbuffers` |
//! | `Parsers::Capnproto::BinaryParser#parse` | `parse_capnproto` |
//! | `Serializers::Capnproto::BinarySerializer#serialize` | `serialize_capnproto` |
//! | `Validators::SchemaValidator#validate` | `validate_schema` |
//! | `Validators::TypeValidator.validate_field` | `validate_field_type` |
//! | `Validators::TypeValidator.validate_message` | `validate_message_types` |
//!
//! Schemas and messages cross the boundary as plain Ruby data — the
//! flattened descriptors `lib/unibuf/native_bridge.rb` builds — so the
//! engines in the sibling modules never touch the Ruby VM and stay
//! unit-testable with plain `cargo test`.

// The engines are method-for-method ports of the Ruby classes, so they
// keep the whole surface those classes expose (far pointers,
// capabilities, byte reads, the type predicates). The entry points
// reach most of it; `cargo test` reaches the rest.
#![allow(dead_code)]

mod capnproto;
mod capnproto_schema;
mod error;
mod flatbuffers;
mod flatbuffers_schema;
mod proto3;
mod proto3_schema;
mod schema_common;
mod textproto;
mod validators;
mod value;

use capnproto::{BinaryParser as CapnprotoParser, BinarySerializer as CapnprotoSerializer};
use flatbuffers::{BinaryParser as FlatbuffersParser, BinarySerializer as FlatbuffersSerializer};
use magnus::{
    encoding::EncodingCapable, function, method, prelude::*, typed_data::Obj, Error, Integer,
    Module, RArray, RHash, RString, Ruby, Symbol, Value,
};
use proto3::{BinarySerializer as Proto3Serializer, Schema as Proto3Schema, WireFormatParser};
use validators::SchemaValidator;

use crate::capnproto::Schema as CapnprotoSchema;
use crate::error::EngineError;
use crate::flatbuffers::Schema as FlatbuffersSchema;
use crate::value::{Enc, Field, MapKey, RbMap};

/// The engine version, for diagnostics (`UNIBUF::Native::VERSION`).
const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Resolve a Ruby exception class by dotted name. Each scope is either a
/// class (`Object`) or a module (`Unibuf`), so the walk carries a plain
/// `Value` and reaches the lookup through whichever wrapper fits.
fn exception_class(ruby: &Ruby, name: &str) -> magnus::ExceptionClass {
    let mut scope = ruby.class_object().as_value();

    for part in name.split("::") {
        scope = match magnus::RModule::from_value(scope) {
            Some(module) => match module.const_get::<_, Value>(part) {
                Ok(found) => found,
                Err(_) => return ruby.exception_runtime_error(),
            },
            None => match magnus::RClass::from_value(scope) {
                Some(class) => match class.const_get::<_, Value>(part) {
                    Ok(found) => found,
                    Err(_) => return ruby.exception_runtime_error(),
                },
                None => return ruby.exception_runtime_error(),
            },
        };
    }

    magnus::ExceptionClass::from_value(scope).unwrap_or_else(|| ruby.exception_runtime_error())
}

/// Map an engine failure onto the Ruby exception the reference
/// implementation raises for the same condition.
fn ruby_error(ruby: &Ruby, error: EngineError) -> Error {
    let class = match &error {
        EngineError::Argument(_) => ruby.exception_arg_error(),
        EngineError::Parse(_) => exception_class(ruby, "Unibuf::ParseError"),
        EngineError::Serialization(_) => exception_class(ruby, "Unibuf::SerializationError"),
        EngineError::TypeCoercion(_) => exception_class(ruby, "Unibuf::TypeCoercionError"),
        EngineError::Validation(_) => exception_class(ruby, "Unibuf::TypeValidationError"),
        EngineError::Type(_) => ruby.exception_type_error(),
        EngineError::NoMethod(_) => ruby.exception_no_method_error(),
        EngineError::Runtime(_) => ruby.exception_runtime_error(),
    };

    Error::new(class, error.message().to_string())
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// Read a Ruby value into the engines' flattened form.
fn value_from_ruby(ruby: &Ruby, value: Value) -> Result<crate::value::Value, Error> {
    use crate::value::Value as Flat;

    if value.is_nil() {
        return Ok(Flat::Nil);
    }
    // `true`/`false` strictly: a `bool` conversion would report every
    // truthy Ruby object as `true`.
    if magnus::value::Qtrue::from_value(value).is_some() {
        return Ok(Flat::Bool(true));
    }
    if magnus::value::Qfalse::from_value(value).is_some() {
        return Ok(Flat::Bool(false));
    }
    // Integers and Floats strictly by type: the numeric conversions
    // truncate (a Float would become an Integer), which would silently
    // change what the engines encode.
    if let Some(integer) = magnus::Integer::from_value(value) {
        return Ok(Flat::Int(integer.to_i128()?));
    }
    if let Some(float) = magnus::Float::from_value(value) {
        return Ok(Flat::Float(float.to_f64()));
    }
    if let Some(string) = RString::from_value(value) {
        let bytes = string.to_bytes();
        let enc = if string.enc_get() == ruby.utf8_encindex() {
            Enc::Utf8
        } else {
            Enc::Binary
        };
        return Ok(Flat::Str(bytes.to_vec(), enc));
    }
    if let Some(symbol) = magnus::Symbol::from_value(value) {
        return Ok(Flat::Symbol(symbol.name()?.to_string()));
    }
    if let Some(array) = RArray::from_value(value) {
        let items = array
            .into_iter()
            .map(|item| value_from_ruby(ruby, item))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Flat::Array(items));
    }
    if let Some(hash) = RHash::from_value(value) {
        return Ok(Flat::Map(map_from_ruby(ruby, hash)?));
    }

    Ok(Flat::Other(class_name_of(value)?))
}

/// Build an [`RbMap`] from a Ruby Hash, preserving key kind and order.
fn map_from_ruby(ruby: &Ruby, hash: RHash) -> Result<RbMap, Error> {
    let mut map = RbMap::default();

    hash.foreach(|key: Value, value: Value| {
        let key = if let Some(symbol) = magnus::Symbol::from_value(key) {
            MapKey::Symbol(symbol.name()?.to_string())
        } else {
            MapKey::Str(
                <String as magnus::TryConvert>::try_convert(key).unwrap_or_else(|_| String::new()),
            )
        };
        let value = value_from_ruby(ruby, value)?;

        // `map[key] = value`: assignment keeps the original position.
        match key {
            MapKey::Str(name) => map.set_str(name, value),
            MapKey::Symbol(name) => map.set_sym(name, value),
        }
        Ok(magnus::r_hash::ForEach::Continue)
    })?;

    Ok(map)
}

/// `value.class.to_s` — for values the engines only need to name.
fn class_name_of(value: Value) -> Result<String, Error> {
    let class: Value = value.funcall("class", ())?;
    let name: RString = class.funcall("to_s", ())?;
    name.to_string()
}

/// Hand an engine value back to Ruby in the legacy Hash/Array/scalar shape.
fn value_to_ruby(ruby: &Ruby, value: &crate::value::Value) -> Result<Value, Error> {
    Ok(match value {
        crate::value::Value::Nil => ruby.qnil().as_value(),
        crate::value::Value::Bool(boolean) => {
            if *boolean {
                ruby.qtrue().as_value()
            } else {
                ruby.qfalse().as_value()
            }
        }
        crate::value::Value::Int(integer) => ruby.integer_from_i128(*integer).as_value(),
        crate::value::Value::Float(float) => ruby.float_from_f64(*float).as_value(),
        crate::value::Value::Str(bytes, Enc::Utf8) => ruby
            .enc_str_new(bytes.as_slice(), ruby.utf8_encoding())
            .as_value(),
        crate::value::Value::Str(bytes, Enc::Binary) => ruby
            .enc_str_new(bytes.as_slice(), ruby.ascii8bit_encoding())
            .as_value(),
        crate::value::Value::Symbol(name) => ruby.to_symbol(name.as_str()).as_value(),
        crate::value::Value::Array(items) => {
            let array = ruby.ary_new_capa(items.len());
            for item in items {
                array.push(value_to_ruby(ruby, item)?)?;
            }
            array.as_value()
        }
        crate::value::Value::Map(map) => hash_to_ruby(ruby, map)?.as_value(),
        crate::value::Value::Message(fields) => {
            let hash = ruby.hash_new();
            hash.aset("fields", fields_to_legacy_ruby(ruby, fields)?)?;
            hash.as_value()
        }
        crate::value::Value::Other(name) => {
            return Err(Error::new(
                ruby.exception_type_error(),
                format!("cannot return an instance of {name} to Ruby"),
            ))
        }
    })
}

/// Build a Ruby Hash from an [`RbMap`], preserving key kinds and order.
fn hash_to_ruby(ruby: &Ruby, map: &RbMap) -> Result<RHash, Error> {
    let hash = ruby.hash_new_capa(map.entries.len());

    for (key, value) in map.iter() {
        let key_value = match key {
            MapKey::Str(name) => ruby.str_new(name).as_value(),
            MapKey::Symbol(name) => ruby.to_symbol(name.as_str()).as_value(),
        };
        hash.aset(key_value, value_to_ruby(ruby, value)?)?;
    }

    Ok(hash)
}

/// Build the legacy `{"name" => ..., "value" => ...}` array.
fn fields_to_legacy_ruby(ruby: &Ruby, fields: &[Field]) -> Result<RArray, Error> {
    let array = ruby.ary_new_capa(fields.len());

    for field in fields {
        let hash = ruby.hash_new();
        hash.aset("name", ruby.str_new(field.name.as_str()))?;
        hash.aset("value", value_to_ruby(ruby, &field.value)?)?;
        array.push(hash)?;
    }

    Ok(array)
}

// ---------------------------------------------------------------------------
// Typed value objects
// ---------------------------------------------------------------------------

/// `Unibuf::Native::Field` — a typed protocol field with `name` and `value`.
#[magnus::wrap(class = "Unibuf::Native::Field", free_immediately)]
pub(crate) struct FieldHandle {
    field: Field,
}

impl FieldHandle {
    fn name(&self) -> &str {
        &self.field.name
    }

    fn value(ruby: &Ruby, this: &Self) -> Result<Value, Error> {
        value_to_typed_ruby(ruby, &this.field.value)
    }

    fn message(&self) -> bool {
        matches!(this_value(&self.field), crate::value::Value::Message(_))
    }

    fn map(&self) -> bool {
        matches!(this_value(&self.field), crate::value::Value::Map(_))
    }

    fn list(&self) -> bool {
        matches!(this_value(&self.field), crate::value::Value::Array(_))
    }

    fn scalar(&self) -> bool {
        !self.message() && !self.map() && !self.list()
    }

    fn to_h(ruby: &Ruby, this: &Self) -> Result<RHash, Error> {
        let hash = ruby.hash_new();
        hash.aset("name", ruby.str_new(this.field.name.as_str()))?;
        hash.aset("value", value_to_ruby(ruby, &this.field.value)?)?;
        Ok(hash)
    }

    fn eq(&self, other: Value) -> bool {
        match Obj::<Self>::try_convert(other) {
            Ok(other) => self.field == other.field,
            Err(_) => false,
        }
    }

    fn hash_value(ruby: &Ruby, this: &Self) -> Result<Integer, Error> {
        Self::to_h(ruby, this)?.funcall("hash", ())
    }

    fn inspect(&self) -> String {
        format!("#<Unibuf::Native::Field name={:?}>", self.field.name)
    }
}

fn this_value(field: &Field) -> &crate::value::Value {
    &field.value
}

/// `Unibuf::Native::Message` — a recursively typed nested message.
#[magnus::wrap(class = "Unibuf::Native::Message", free_immediately)]
pub(crate) struct MessageHandle {
    fields: Vec<Field>,
}

impl MessageHandle {
    fn fields(ruby: &Ruby, this: &Self) -> Result<RArray, Error> {
        let array = ruby.ary_new_capa(this.fields.len());
        for field in &this.fields {
            array.push(ruby.obj_wrap(FieldHandle {
                field: field.clone(),
            }))?;
        }
        Ok(array)
    }

    fn find_field(ruby: &Ruby, this: &Self, name: Value) -> Result<Value, Error> {
        let name = value_name(ruby, name)?;
        match this.fields.iter().find(|field| field.name == name) {
            Some(field) => Ok(ruby
                .obj_wrap(FieldHandle {
                    field: field.clone(),
                })
                .as_value()),
            None => Ok(ruby.qnil().as_value()),
        }
    }

    fn field_names(ruby: &Ruby, this: &Self) -> Result<RArray, Error> {
        let array = ruby.ary_new_capa(this.fields.len());
        for field in &this.fields {
            array.push(ruby.str_new(field.name.as_str()))?;
        }
        Ok(array)
    }

    fn empty(&self) -> bool {
        self.fields.is_empty()
    }

    fn length(ruby: &Ruby, this: &Self) -> Value {
        ruby.integer_from_u64(this.fields.len() as u64).as_value()
    }

    fn to_h(ruby: &Ruby, this: &Self) -> Result<RHash, Error> {
        let hash = ruby.hash_new();
        hash.aset("fields", fields_to_legacy_ruby(ruby, &this.fields)?)?;
        Ok(hash)
    }

    fn eq(&self, other: Value) -> bool {
        match Obj::<Self>::try_convert(other) {
            Ok(other) => self.fields == other.fields,
            Err(_) => false,
        }
    }

    fn hash_value(ruby: &Ruby, this: &Self) -> Result<Integer, Error> {
        Self::to_h(ruby, this)?.funcall("hash", ())
    }

    fn inspect(&self) -> String {
        format!("#<Unibuf::Native::Message fields={}>", self.fields.len())
    }
}

/// `Unibuf::Native::MapEntry` — one typed key/value entry in a MapValue.
#[magnus::wrap(class = "Unibuf::Native::MapEntry", free_immediately)]
pub(crate) struct MapEntryHandle {
    key: MapKey,
    value: crate::value::Value,
}

impl MapEntryHandle {
    fn key(ruby: &Ruby, this: &Self) -> Value {
        match &this.key {
            MapKey::Str(name) => ruby.str_new(name).as_value(),
            MapKey::Symbol(name) => ruby.to_symbol(name.as_str()).as_value(),
        }
    }

    fn value(ruby: &Ruby, this: &Self) -> Result<Value, Error> {
        value_to_typed_ruby(ruby, &this.value)
    }

    fn eq(&self, other: Value) -> bool {
        match Obj::<Self>::try_convert(other) {
            Ok(other) => self.key == other.key && self.value == other.value,
            Err(_) => false,
        }
    }

    fn hash_value(ruby: &Ruby, this: &Self) -> Result<Integer, Error> {
        let pair = ruby.ary_new_capa(2);
        pair.push(Self::key(ruby, this))?;
        pair.push(Self::value(ruby, this)?)?;
        pair.funcall("hash", ())
    }

    fn inspect(&self) -> String {
        format!("#<Unibuf::Native::MapEntry key={:?}>", self.key.name())
    }
}

/// `Unibuf::Native::MapValue` — a typed ordered map with key-kind-preserving
/// entries (String or Symbol keys).
#[magnus::wrap(class = "Unibuf::Native::MapValue", free_immediately)]
pub(crate) struct MapValueHandle {
    map: RbMap,
}

impl MapValueHandle {
    fn entries(ruby: &Ruby, this: &Self) -> Result<RArray, Error> {
        let array = ruby.ary_new_capa(this.map.entries.len());
        for (key, value) in this.map.iter() {
            array.push(ruby.obj_wrap(MapEntryHandle {
                key: key.clone(),
                value: value.clone(),
            }))?;
        }
        Ok(array)
    }

    fn keys(ruby: &Ruby, this: &Self) -> Result<RArray, Error> {
        let array = ruby.ary_new_capa(this.map.entries.len());
        for (key, _) in this.map.iter() {
            let key_value = match key {
                MapKey::Str(name) => ruby.str_new(name).as_value(),
                MapKey::Symbol(name) => ruby.to_symbol(name.as_str()).as_value(),
            };
            array.push(key_value)?;
        }
        Ok(array)
    }

    fn values(ruby: &Ruby, this: &Self) -> Result<RArray, Error> {
        let array = ruby.ary_new_capa(this.map.entries.len());
        for (_, value) in this.map.iter() {
            array.push(value_to_typed_ruby(ruby, value)?)?;
        }
        Ok(array)
    }

    fn empty(&self) -> bool {
        self.map.entries.is_empty()
    }

    fn length(ruby: &Ruby, this: &Self) -> Value {
        ruby.integer_from_u64(this.map.entries.len() as u64)
            .as_value()
    }

    fn lookup(ruby: &Ruby, map: &RbMap, key: Value) -> Result<Option<Value>, Error> {
        let value = if let Some(symbol) = Symbol::from_value(key) {
            let name = symbol.name().map_err(|_| {
                ruby_error(
                    ruby,
                    EngineError::Type("key is not valid UTF-8".to_string()),
                )
            })?;
            map.get_sym(name.as_ref())
        } else {
            let name = value_name(ruby, key)?;
            map.get_str(&name)
        };
        match value {
            Some(value) => Ok(Some(value_to_typed_ruby(ruby, value)?)),
            None => Ok(None),
        }
    }

    fn get(ruby: &Ruby, this: &Self, key: Value) -> Result<Value, Error> {
        match Self::lookup(ruby, &this.map, key)? {
            Some(value) => Ok(value),
            None => Ok(ruby.qnil().as_value()),
        }
    }

    fn key_present(ruby: &Ruby, this: &Self, key: Value) -> Result<bool, Error> {
        if let Some(symbol) = Symbol::from_value(key) {
            let name = symbol.name().map_err(|_| {
                ruby_error(
                    ruby,
                    EngineError::Type("key is not valid UTF-8".to_string()),
                )
            })?;
            return Ok(this.map.get_sym(name.as_ref()).is_some());
        }
        let name = value_name(ruby, key)?;
        Ok(this.map.get_str(&name).is_some())
    }

    fn to_h(ruby: &Ruby, this: &Self) -> Result<RHash, Error> {
        hash_to_ruby(ruby, &this.map)
    }

    fn eq(&self, other: Value) -> bool {
        match Obj::<Self>::try_convert(other) {
            Ok(other) => self.map == other.map,
            Err(_) => false,
        }
    }

    fn hash_value(ruby: &Ruby, this: &Self) -> Result<Integer, Error> {
        Self::to_h(ruby, this)?.funcall("hash", ())
    }

    fn inspect(&self) -> String {
        let names: Vec<String> = self
            .map
            .iter()
            .map(|(key, _)| key.name().to_string())
            .collect();
        format!("#<Unibuf::Native::MapValue keys={names:?}>")
    }

    fn method_missing(ruby: &Ruby, this: &Self, args: &[Value]) -> Result<Value, Error> {
        let Some(name_value) = args.first().copied() else {
            return Err(Error::new(
                ruby.exception_arg_error(),
                "method name is required",
            ));
        };
        let name = value_name(ruby, name_value)?;
        let found = this.map.get_str(&name).or_else(|| this.map.get_sym(&name));
        match found {
            Some(value) => value_to_typed_ruby(ruby, value),
            None => Err(Error::new(
                ruby.exception_no_method_error(),
                format!("undefined method `{name}` for {}", Self::inspect(this)),
            )),
        }
    }

    fn respond_to_missing(ruby: &Ruby, this: &Self, args: &[Value]) -> Result<bool, Error> {
        let Some(name_value) = args.first().copied() else {
            return Ok(false);
        };
        let name = value_name(ruby, name_value)?;
        Ok(this.map.get_str(&name).is_some() || this.map.get_sym(&name).is_some())
    }
}

fn value_name(ruby: &Ruby, value: Value) -> Result<String, Error> {
    if let Some(text) = RString::from_value(value) {
        return text.to_string().map_err(|_| {
            ruby_error(
                ruby,
                EngineError::Type("name is not valid UTF-8".to_string()),
            )
        });
    }
    if let Some(symbol) = Symbol::from_value(value) {
        return symbol.name().map(|name| name.into_owned()).map_err(|_| {
            ruby_error(
                ruby,
                EngineError::Type("name is not valid UTF-8".to_string()),
            )
        });
    }
    Err(ruby_error(
        ruby,
        EngineError::Type("name must be a String or Symbol".to_string()),
    ))
}

/// Hand an engine value back to Ruby as a typed object tree.
fn value_to_typed_ruby(ruby: &Ruby, value: &crate::value::Value) -> Result<Value, Error> {
    Ok(match value {
        crate::value::Value::Nil
        | crate::value::Value::Bool(_)
        | crate::value::Value::Int(_)
        | crate::value::Value::Float(_)
        | crate::value::Value::Str(_, _)
        | crate::value::Value::Symbol(_) => value_to_ruby(ruby, value)?,
        crate::value::Value::Array(items) => {
            let array = ruby.ary_new_capa(items.len());
            for item in items {
                array.push(value_to_typed_ruby(ruby, item)?)?;
            }
            array.as_value()
        }
        crate::value::Value::Map(map) => ruby
            .obj_wrap(MapValueHandle { map: map.clone() })
            .as_value(),
        crate::value::Value::Message(fields) => ruby
            .obj_wrap(MessageHandle {
                fields: fields.clone(),
            })
            .as_value(),
        crate::value::Value::Other(name) => {
            return Err(Error::new(
                ruby.exception_type_error(),
                format!("cannot return an instance of {name} to Ruby"),
            ))
        }
    })
}

fn fields_to_typed_ruby(ruby: &Ruby, fields: &[Field]) -> Result<RArray, Error> {
    let array = ruby.ary_new_capa(fields.len());
    for field in fields {
        array.push(ruby.obj_wrap(FieldHandle {
            field: field.clone(),
        }))?;
    }
    Ok(array)
}

/// Read a compiled message: an Array of `[name, value, nested]` triples
/// (see `Unibuf::NativeBridge.message_fields`).
fn fields_from_ruby(ruby: &Ruby, array: RArray) -> Result<Vec<Field>, Error> {
    let mut fields = Vec::with_capacity(array.len());

    for item in array {
        let triple = RArray::from_value(item).ok_or_else(|| {
            Error::new(
                ruby.exception_type_error(),
                "expected a compiled field [name, value, nested]",
            )
        })?;
        let parts: Vec<Value> = triple.into_iter().collect();
        if parts.len() != 3 {
            return Err(Error::new(
                ruby.exception_type_error(),
                "expected a compiled field [name, value, nested]",
            ));
        }

        let name = <String as magnus::TryConvert>::try_convert(parts[0])?;
        let nested = RArray::from_value(parts[2]);

        let value = match nested {
            Some(nested) => crate::value::Value::Message(fields_from_ruby(ruby, nested)?),
            None => value_from_ruby(ruby, parts[1])?,
        };

        fields.push(Field::new(name, value));
    }

    Ok(fields)
}

/// A named argument that may be `nil`.
fn optional_name(value: Value) -> Result<Option<String>, Error> {
    if value.is_nil() {
        return Ok(None);
    }

    <Option<String> as magnus::TryConvert>::try_convert(value)
}

// ---------------------------------------------------------------------------
// Schema descriptors
// ---------------------------------------------------------------------------

/// Read a Hash entry.
fn hash_get(hash: RHash, key: &str) -> Result<Option<Value>, Error> {
    Ok(hash.get(key))
}

/// Read an Array-of-Hash entry.
fn hash_array(hash: RHash, key: &str) -> Result<Vec<RHash>, Error> {
    match hash_get(hash, key)? {
        Some(value) => match RArray::from_value(value) {
            Some(array) => {
                let mut hashes = Vec::with_capacity(array.len());
                for item in array {
                    match RHash::from_value(item) {
                        Some(hash) => hashes.push(hash),
                        None => {
                            return Err(Error::new(
                                Ruby::get()
                                    .expect("Ruby VM available in extension calls")
                                    .exception_type_error(),
                                format!("expected a Hash in {key}"),
                            ))
                        }
                    }
                }
                Ok(hashes)
            }
            None => Ok(Vec::new()),
        },
        None => Ok(Vec::new()),
    }
}

/// Read an optional String entry.
fn hash_string(hash: RHash, key: &str) -> Result<Option<String>, Error> {
    match hash_get(hash, key)? {
        Some(value) if !value.is_nil() => {
            <Option<String> as magnus::TryConvert>::try_convert(value)
        }
        _ => Ok(None),
    }
}

/// Read an Integer entry.
fn hash_integer(hash: RHash, key: &str) -> Result<Option<i128>, Error> {
    match hash_get(hash, key)? {
        Some(value) if !value.is_nil() => {
            let integer: i128 = magnus::TryConvert::try_convert(value)?;
            Ok(Some(integer))
        }
        _ => Ok(None),
    }
}

/// Build the proto3 schema descriptor (`NativeBridge.proto3_schema`).
fn proto3_schema_from_ruby(ruby: &Ruby, hash: RHash) -> Result<Proto3Schema, Error> {
    let mut messages = Vec::new();

    for message in hash_array(hash, "messages")? {
        let mut fields = Vec::new();

        for field in hash_array(message, "fields")? {
            fields.push(proto3::FieldDef {
                name: hash_string(field, "name")?.unwrap_or_default(),
                number: hash_integer(field, "number")?,
                type_: hash_string(field, "type")?.unwrap_or_default(),
                label: hash_string(field, "label")?,
                map: hash_integer(field, "map")?.unwrap_or(0) != 0,
            });
        }

        messages.push(proto3::MessageDef {
            name: hash_string(message, "name")?.unwrap_or_default(),
            fields,
        });
    }

    let _ = ruby;
    Ok(Proto3Schema { messages })
}

/// Build the FlatBuffers schema descriptor
/// (`NativeBridge.flatbuffers_schema`).
fn flatbuffers_schema_from_ruby(hash: RHash) -> Result<FlatbuffersSchema, Error> {
    let objects = |key: &str| -> Result<Vec<flatbuffers::ObjectDef>, Error> {
        let mut defs = Vec::new();

        for object in hash_array(hash, key)? {
            let mut fields = Vec::new();

            for field in hash_array(object, "fields")? {
                let type_ = match hash_string(field, "vector")? {
                    Some(element) => flatbuffers::FbType::Vector(element),
                    None => {
                        flatbuffers::FbType::Named(hash_string(field, "type")?.unwrap_or_default())
                    }
                };
                fields.push(flatbuffers::FieldDef {
                    name: hash_string(field, "name")?.unwrap_or_default(),
                    type_,
                });
            }

            defs.push(flatbuffers::ObjectDef {
                name: hash_string(object, "name")?.unwrap_or_default(),
                fields,
            });
        }

        Ok(defs)
    };

    let mut enums = Vec::new();
    for enum_def in hash_array(hash, "enums")? {
        let mut values = Vec::new();
        if let Some(raw) = hash_get(enum_def, "values")? {
            if let Some(pairs) = RHash::from_value(raw) {
                pairs.foreach(|name: Value, number: Value| {
                    let name: String = magnus::TryConvert::try_convert(name)?;
                    let number: i128 = magnus::TryConvert::try_convert(number)?;
                    values.push((name, number));
                    Ok(magnus::r_hash::ForEach::Continue)
                })?;
            }
        }

        enums.push(flatbuffers::EnumDef {
            name: hash_string(enum_def, "name")?.unwrap_or_default(),
            type_: hash_string(enum_def, "type")?.unwrap_or_default(),
            values,
        });
    }

    let mut unions = Vec::new();
    if let Some(raw) = hash_get(hash, "unions")? {
        if let Some(array) = RArray::from_value(raw) {
            for item in array {
                if let Ok(name) = <String as magnus::TryConvert>::try_convert(item) {
                    unions.push(name);
                }
            }
        }
    }

    Ok(FlatbuffersSchema {
        root_type: hash_string(hash, "root_type")?,
        tables: objects("tables")?,
        structs: objects("structs")?,
        enums,
        unions,
    })
}

/// Build the Cap'n Proto schema descriptor
/// (`NativeBridge.capnproto_schema`).
fn capnproto_schema_from_ruby(ruby: &Ruby, hash: RHash) -> Result<CapnprotoSchema, Error> {
    let mut structs = Vec::new();

    for struct_def in hash_array(hash, "structs")? {
        let mut fields = Vec::new();

        for field in hash_array(struct_def, "fields")? {
            let type_ = match hash_string(field, "element_type")? {
                // A `List(T)` generic (`type[:generic] == "List"`).
                Some(element) => capnproto::CapType::List(element),
                None => match hash_string(field, "type")? {
                    Some(name) => capnproto::CapType::Named(name),
                    // A generic Hash type the reference neither reads nor
                    // writes.
                    None => capnproto::CapType::Other,
                },
            };

            let default_value = match hash_get(field, "default_value")? {
                Some(value) => value_from_ruby(ruby, value)?,
                None => crate::value::Value::Nil,
            };

            fields.push(capnproto::FieldDef {
                name: hash_string(field, "name")?.unwrap_or_default(),
                ordinal: hash_integer(field, "ordinal")?,
                type_,
                default_value,
            });
        }

        structs.push(capnproto::StructDef {
            name: hash_string(struct_def, "name")?.unwrap_or_default(),
            fields,
        });
    }

    let mut enums = Vec::new();
    for enum_def in hash_array(hash, "enums")? {
        let mut values = Vec::new();
        if let Some(raw) = hash_get(enum_def, "values")? {
            if let Some(pairs) = RHash::from_value(raw) {
                pairs.foreach(|name: Value, ordinal: Value| {
                    let name: String = magnus::TryConvert::try_convert(name)?;
                    let ordinal: i128 = magnus::TryConvert::try_convert(ordinal)?;
                    values.push((name, ordinal));
                    Ok(magnus::r_hash::ForEach::Continue)
                })?;
            }
        }

        enums.push(capnproto::EnumDef {
            name: hash_string(enum_def, "name")?.unwrap_or_default(),
            values,
        });
    }

    Ok(CapnprotoSchema { structs, enums })
}

// ---------------------------------------------------------------------------
// Protocol Buffers binary (wire) format
// ---------------------------------------------------------------------------

/// `Parsers::Binary::WireFormatParser#parse`: the message's fields as an
/// Array of `{"name" => ..., "value" => ...}` Hashes.
fn parse_binary(data: RString, schema: RHash, message_type: Value) -> Result<RArray, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    if data.is_empty() {
        return Err(ruby_error(
            &ruby,
            EngineError::Argument("Binary data cannot be empty".to_string()),
        ));
    }

    let schema = proto3_schema_from_ruby(&ruby, schema)?;
    let message_type = optional_name(message_type)?;

    let fields = WireFormatParser::new(&schema)
        .parse(&data.to_bytes(), message_type.as_deref())
        .map_err(|e| ruby_error(&ruby, e))?;

    fields_to_typed_ruby(&ruby, &fields)
}

/// `Serializers::BinarySerializer#serialize`: the wire bytes.
fn serialize_binary(fields: RArray, schema: RHash, message_type: Value) -> Result<RString, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let schema = proto3_schema_from_ruby(&ruby, schema)?;
    let message_type = optional_name(message_type)?;
    let fields = fields_from_ruby(&ruby, fields)?;

    let bytes = Proto3Serializer::new(&schema)
        .serialize(&fields, message_type.as_deref())
        .map_err(|e| ruby_error(&ruby, e))?;

    Ok(ruby.enc_str_new(bytes.as_slice(), ruby.ascii8bit_encoding()))
}

// ---------------------------------------------------------------------------
// FlatBuffers
// ---------------------------------------------------------------------------

/// `Parsers::Flatbuffers::BinaryParser#parse`: the root table as a Hash.
fn parse_flatbuffers(data: RString, schema: RHash) -> Result<Value, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    if data.is_empty() {
        return Err(ruby_error(
            &ruby,
            EngineError::Argument("Binary data cannot be empty".to_string()),
        ));
    }

    let schema = flatbuffers_schema_from_ruby(schema)?;

    let value = FlatbuffersParser::new(&schema)
        .parse(&data.to_bytes())
        .map_err(|e| ruby_error(&ruby, e))?;

    value_to_typed_ruby(&ruby, &value)
}

/// `Serializers::Flatbuffers::BinarySerializer#serialize`: the buffer.
fn serialize_flatbuffers(data: RHash, schema: RHash) -> Result<RString, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    if data.is_nil() {
        return Err(ruby_error(
            &ruby,
            EngineError::Argument("Data cannot be nil".to_string()),
        ));
    }

    let schema = flatbuffers_schema_from_ruby(schema)?;
    let data = map_from_ruby(&ruby, data)?;

    let bytes = FlatbuffersSerializer::new(&schema)
        .serialize(&data)
        .map_err(|e| ruby_error(&ruby, e))?;

    Ok(ruby.enc_str_new(bytes.as_slice(), ruby.ascii8bit_encoding()))
}

// ---------------------------------------------------------------------------
// Cap'n Proto
// ---------------------------------------------------------------------------

/// `Parsers::Capnproto::BinaryParser#parse`: the root struct as a Hash
/// with Symbol keys.
fn parse_capnproto(data: RString, schema: RHash, root_type: Value) -> Result<Value, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let schema = capnproto_schema_from_ruby(&ruby, schema)?;
    let root_type = optional_name(root_type)?;

    let value = CapnprotoParser::new(&schema)
        .parse(&data.to_bytes(), root_type.as_deref())
        .map_err(|e| ruby_error(&ruby, e))?;

    value_to_typed_ruby(&ruby, &value)
}

/// `Serializers::Capnproto::BinarySerializer#serialize`: the segments.
fn serialize_capnproto(data: RHash, schema: RHash, root_type: Value) -> Result<RString, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let schema = capnproto_schema_from_ruby(&ruby, schema)?;
    let root_type = optional_name(root_type)?;
    let data = map_from_ruby(&ruby, data)?;

    let bytes = CapnprotoSerializer::new(&schema)
        .serialize(&data, root_type.as_deref())
        .map_err(|e| ruby_error(&ruby, e))?;

    Ok(ruby.enc_str_new(bytes.as_slice(), ruby.ascii8bit_encoding()))
}

// ---------------------------------------------------------------------------
// Validators
// ---------------------------------------------------------------------------

/// `Validators::SchemaValidator#validate`: the list of errors.
fn validate_schema(fields: RArray, schema: RHash, message_type: Value) -> Result<RArray, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let schema = proto3_schema_from_ruby(&ruby, schema)?;
    let message_type = optional_name(message_type)?;
    let fields = fields_from_ruby(&ruby, fields)?;

    let errors = SchemaValidator::new(&schema)
        .validate(&fields, message_type.as_deref())
        .map_err(|e| ruby_error(&ruby, e))?;

    let array = ruby.ary_new_capa(errors.len());
    for error in &errors {
        array.push(ruby.str_new(error.as_str()))?;
    }

    Ok(array)
}

/// `Validators::TypeValidator.validate_field`: `true`, or a
/// `Unibuf::TypeValidationError`.
fn validate_field_type(name: RString, value: Value, expected_type: Value) -> Result<Value, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let name = name.to_string()?;
    let value = value_from_ruby(&ruby, value)?;
    // `VALID_TYPES[expected_type]` takes any Ruby object; a non-Symbol
    // reaches the unknown-type branch under its own `to_s`.
    let expected_type = match magnus::Symbol::from_value(expected_type) {
        Some(symbol) => symbol.name()?.to_string(),
        None => {
            let text: RString = expected_type.funcall("to_s", ())?;
            text.to_string()?
        }
    };

    validators::validate_field_type(&name, &value, &expected_type)
        .map_err(|e| ruby_error(&ruby, e))?;

    Ok(ruby.qtrue().as_value())
}

/// `Validators::TypeValidator.validate_message`: the list of errors.
fn validate_message_types(fields: RArray, type_schema: RHash) -> Result<RArray, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");

    let fields = fields_from_ruby(&ruby, fields)?;
    let type_schema = map_from_ruby(&ruby, type_schema)?;

    let errors = validators::validate_message_types(&fields, &type_schema);
    let array = ruby.ary_new_capa(errors.len());
    for error in &errors {
        array.push(ruby.str_new(error.as_str()))?;
    }

    Ok(array)
}

/// `Parsers::Textproto::Parser#parse`: the message as a typed
/// `Unibuf::Native::Message` tree.
fn parse_textproto(content: RString) -> Result<Value, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");
    let enc = string_encoding(&ruby, &content);
    let fields = textproto::parse(&content.to_bytes(), enc).map_err(|e| ruby_error(&ruby, e))?;

    value_to_typed_ruby(&ruby, &crate::value::Value::Message(fields))
}

/// The encoding a Ruby string carries, so parsed strings keep it.
fn string_encoding(ruby: &Ruby, string: &RString) -> Enc {
    if string.enc_get() == ruby.utf8_encindex() {
        Enc::Utf8
    } else {
        Enc::Binary
    }
}

/// A schema parser engine returning the descriptor as a `Value::Map`.
fn parse_schema_descriptor(
    engine: fn(&[u8], Enc) -> Result<crate::value::Value, EngineError>,
    content: RString,
) -> Result<Value, Error> {
    let ruby = Ruby::get().expect("Ruby VM available in extension calls");
    let enc = string_encoding(&ruby, &content);
    let descriptor = engine(&content.to_bytes(), enc).map_err(|e| ruby_error(&ruby, e))?;

    value_to_ruby(&ruby, &descriptor)
}

/// `Unibuf.parse_schema`: the proto3 schema descriptor.
fn parse_proto3_schema(content: RString) -> Result<Value, Error> {
    parse_schema_descriptor(proto3_schema::parse, content)
}

/// `Unibuf.parse_flatbuffers_schema`: the FlatBuffers schema descriptor.
fn parse_flatbuffers_schema(content: RString) -> Result<Value, Error> {
    parse_schema_descriptor(flatbuffers_schema::parse, content)
}

/// `Unibuf.parse_capnproto_schema`: the Cap'n Proto schema descriptor.
fn parse_capnproto_schema(content: RString) -> Result<Value, Error> {
    parse_schema_descriptor(capnproto_schema::parse, content)
}

// ---------------------------------------------------------------------------
// Module definition
// ---------------------------------------------------------------------------

#[magnus::init]
fn init(ruby: &Ruby) -> Result<(), Error> {
    // Idempotent: when the Ruby unibuf gem has already defined the
    // module, the native surface lands under it as UNIBUF::Native.
    let parent = ruby.define_module("Unibuf")?;
    let module = parent.define_module("Native")?;
    module.const_set("VERSION", ruby.str_new(ENGINE_VERSION))?;

    module.define_module_function("parse_textproto", function!(parse_textproto, 1))?;
    module.define_module_function("parse_proto3_schema", function!(parse_proto3_schema, 1))?;
    module.define_module_function(
        "parse_flatbuffers_schema",
        function!(parse_flatbuffers_schema, 1),
    )?;
    module.define_module_function(
        "parse_capnproto_schema",
        function!(parse_capnproto_schema, 1),
    )?;
    module.define_module_function("parse_binary", function!(parse_binary, 3))?;
    module.define_module_function("serialize_binary", function!(serialize_binary, 3))?;
    module.define_module_function("parse_flatbuffers", function!(parse_flatbuffers, 2))?;
    module.define_module_function("serialize_flatbuffers", function!(serialize_flatbuffers, 2))?;
    module.define_module_function("parse_capnproto", function!(parse_capnproto, 3))?;
    module.define_module_function("serialize_capnproto", function!(serialize_capnproto, 3))?;
    module.define_module_function("validate_schema", function!(validate_schema, 3))?;
    module.define_module_function("validate_field_type", function!(validate_field_type, 3))?;
    module.define_module_function(
        "validate_message_types",
        function!(validate_message_types, 2),
    )?;

    let field = module.define_class("Field", ruby.class_object())?;
    field.undef_default_alloc_func();
    field.define_method("name", method!(FieldHandle::name, 0))?;
    field.define_method("value", method!(FieldHandle::value, 0))?;
    field.define_method("message?", method!(FieldHandle::message, 0))?;
    field.define_method("map?", method!(FieldHandle::map, 0))?;
    field.define_method("list?", method!(FieldHandle::list, 0))?;
    field.define_method("scalar?", method!(FieldHandle::scalar, 0))?;
    field.define_method("to_h", method!(FieldHandle::to_h, 0))?;
    field.define_method("==", method!(FieldHandle::eq, 1))?;
    field.define_method("eql?", method!(FieldHandle::eq, 1))?;
    field.define_method("hash", method!(FieldHandle::hash_value, 0))?;
    field.define_method("to_s", method!(FieldHandle::inspect, 0))?;
    field.define_method("inspect", method!(FieldHandle::inspect, 0))?;

    let message = module.define_class("Message", ruby.class_object())?;
    message.undef_default_alloc_func();
    message.define_method("fields", method!(MessageHandle::fields, 0))?;
    message.define_method("find_field", method!(MessageHandle::find_field, 1))?;
    message.define_method("field_names", method!(MessageHandle::field_names, 0))?;
    message.define_method("empty?", method!(MessageHandle::empty, 0))?;
    message.define_method("length", method!(MessageHandle::length, 0))?;
    message.define_method("size", method!(MessageHandle::length, 0))?;
    message.define_method("to_h", method!(MessageHandle::to_h, 0))?;
    message.define_method("==", method!(MessageHandle::eq, 1))?;
    message.define_method("eql?", method!(MessageHandle::eq, 1))?;
    message.define_method("hash", method!(MessageHandle::hash_value, 0))?;
    message.define_method("to_s", method!(MessageHandle::inspect, 0))?;
    message.define_method("inspect", method!(MessageHandle::inspect, 0))?;

    let map_entry = module.define_class("MapEntry", ruby.class_object())?;
    map_entry.undef_default_alloc_func();
    map_entry.define_method("key", method!(MapEntryHandle::key, 0))?;
    map_entry.define_method("value", method!(MapEntryHandle::value, 0))?;
    map_entry.define_method("==", method!(MapEntryHandle::eq, 1))?;
    map_entry.define_method("eql?", method!(MapEntryHandle::eq, 1))?;
    map_entry.define_method("hash", method!(MapEntryHandle::hash_value, 0))?;
    map_entry.define_method("to_s", method!(MapEntryHandle::inspect, 0))?;
    map_entry.define_method("inspect", method!(MapEntryHandle::inspect, 0))?;

    let map_value = module.define_class("MapValue", ruby.class_object())?;
    map_value.undef_default_alloc_func();
    map_value.define_method("entries", method!(MapValueHandle::entries, 0))?;
    map_value.define_method("keys", method!(MapValueHandle::keys, 0))?;
    map_value.define_method("values", method!(MapValueHandle::values, 0))?;
    map_value.define_method("empty?", method!(MapValueHandle::empty, 0))?;
    map_value.define_method("length", method!(MapValueHandle::length, 0))?;
    map_value.define_method("size", method!(MapValueHandle::length, 0))?;
    map_value.define_method("get", method!(MapValueHandle::get, 1))?;
    map_value.define_method("[]", method!(MapValueHandle::get, 1))?;
    map_value.define_method("key?", method!(MapValueHandle::key_present, 1))?;
    map_value.define_method("include?", method!(MapValueHandle::key_present, 1))?;
    map_value.define_method("to_h", method!(MapValueHandle::to_h, 0))?;
    map_value.define_method("==", method!(MapValueHandle::eq, 1))?;
    map_value.define_method("eql?", method!(MapValueHandle::eq, 1))?;
    map_value.define_method("hash", method!(MapValueHandle::hash_value, 0))?;
    map_value.define_method("to_s", method!(MapValueHandle::inspect, 0))?;
    map_value.define_method("inspect", method!(MapValueHandle::inspect, 0))?;
    map_value.define_method(
        "method_missing",
        method!(MapValueHandle::method_missing, -1),
    )?;
    map_value.define_method(
        "respond_to_missing?",
        method!(MapValueHandle::respond_to_missing, -1),
    )?;

    Ok(())
}
