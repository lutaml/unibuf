//! Ruby-side values, flattened for the engines.
//!
//! The binding in `lib.rs` converts Ruby objects into [`Value`] once,
//! so the engines in `proto3.rs`, `flatbuffers.rs`, `capnproto.rs` and
//! `validators.rs` stay pure Rust — no Ruby VM calls in the byte-level
//! code, and the algorithms are unit-testable with plain `cargo test`.
//!
//! The variants deliberately mirror the *type tests* the Ruby
//! reference performs (`is_a?(String)`, `is_a?(Integer)`, `is_a?(Hash)`,
//! `Field#message_field?`), including the class names that leak into
//! error messages (`got #{value.class}`).

use crate::error::EngineError;

/// The encoding a returned Ruby String carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enc {
    /// `Encoding::BINARY` (ASCII-8BIT) — raw payload bytes.
    Binary,
    /// `Encoding::UTF_8` — decoded text.
    Utf8,
}

/// A Ruby value, flattened.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    /// A Ruby Integer. Ruby's integers are unbounded; every integer the
    /// engines handle (70-bit varints, 64-bit words) fits in `i128`.
    Int(i128),
    Float(f64),
    /// A Ruby String's bytes, with the encoding to hand back to Ruby.
    Str(Vec<u8>, Enc),
    Symbol(String),
    Array(Vec<Value>),
    /// A Ruby Hash that is not a nested message.
    Map(RbMap),
    /// The `{"fields" => [...]}` hash the Ruby reference reaches
    /// through `Field#as_message`, already flattened.
    Message(Vec<Field>),
    /// Any other Ruby object, identified by its class name.
    Other(String),
}

impl Value {
    /// Ruby truthiness: only `nil` and `false` are falsy.
    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    /// `value.nil?`
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// `value.class` — the class name the Ruby reference interpolates
    /// into `got #{value.class}`.
    pub fn class_name(&self) -> String {
        match self {
            Value::Nil => "NilClass".to_string(),
            Value::Bool(true) => "TrueClass".to_string(),
            Value::Bool(false) => "FalseClass".to_string(),
            Value::Int(_) => "Integer".to_string(),
            Value::Float(_) => "Float".to_string(),
            Value::Str(_, _) => "String".to_string(),
            Value::Symbol(_) => "Symbol".to_string(),
            Value::Array(_) => "Array".to_string(),
            Value::Map(_) | Value::Message(_) => "Hash".to_string(),
            Value::Other(name) => name.clone(),
        }
    }

    /// `value.is_a?(String)`
    pub fn is_string(&self) -> bool {
        matches!(self, Value::Str(_, _))
    }

    /// `value.is_a?(Integer)`
    pub fn is_integer(&self) -> bool {
        matches!(self, Value::Int(_))
    }

    /// `value.is_a?(Float)`
    pub fn is_float(&self) -> bool {
        matches!(self, Value::Float(_))
    }

    /// `value.is_a?(Numeric)` — Integer or Float here; every other
    /// Numeric (Rational, Complex) arrives as [`Value::Other`] and is
    /// reported by class name, as Ruby's `is_a?` would.
    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    /// `value.is_a?(TrueClass) || value.is_a?(FalseClass)`
    pub fn is_bool(&self) -> bool {
        matches!(self, Value::Bool(_))
    }

    /// `value.is_a?(Hash)` — a nested message is a Hash in Ruby too.
    pub fn is_hash(&self) -> bool {
        matches!(self, Value::Map(_) | Value::Message(_))
    }

    /// `value.is_a?(Symbol)`
    pub fn is_symbol(&self) -> bool {
        matches!(self, Value::Symbol(_))
    }

    /// `value.to_s` for the values the reference interpolates into
    /// messages (`#{value}`, `#{expected_type}`).
    pub fn to_s(&self) -> String {
        match self {
            Value::Nil => String::new(),
            Value::Bool(v) => v.to_string(),
            Value::Int(v) => v.to_string(),
            // Ruby's Float#to_s: `1.0`, not `1`.
            Value::Float(v) => v.to_string(),
            Value::Str(bytes, _) => String::from_utf8_lossy(bytes).to_string(),
            Value::Symbol(name) => name.clone(),
            Value::Array(_) | Value::Map(_) | Value::Message(_) => self.inspect(),
            Value::Other(name) => name.clone(),
        }
    }

    /// A compact inspection, used where the reference interpolates a
    /// collection into an error message.
    fn inspect(&self) -> String {
        match self {
            Value::Array(items) => {
                let inner: Vec<String> = items.iter().map(|i| i.inspect()).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::Map(map) => {
                let inner: Vec<String> = map
                    .entries
                    .iter()
                    .map(|(k, v)| format!("{} => {}", k.inspect(), v.inspect()))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            Value::Message(_) => "{\"fields\" => [...]}".to_string(),
            other => other.to_s(),
        }
    }

    /// The Integer the reference feeds to `pack`/`&`/`>>`. Mirrors the
    /// `NoMethodError` Ruby raises when the value does not answer the
    /// arithmetic the reference performs on it.
    pub fn as_int(&self, method: &str) -> Result<i128, EngineError> {
        match self {
            Value::Int(v) => Ok(*v),
            other => Err(EngineError::NoMethod(format!(
                "undefined method `{method}' for {}",
                other.describe()
            ))),
        }
    }

    /// The Float the reference feeds to `pack("f")`/`pack("e")`. Ruby's
    /// `Array#pack` converts Integers and raises `TypeError` for
    /// anything else.
    pub fn as_float(&self) -> Result<f64, EngineError> {
        match self {
            Value::Int(v) => Ok(*v as f64),
            Value::Float(v) => Ok(*v),
            other => Err(EngineError::Type(format!(
                "can't convert {} into Float",
                other.describe()
            ))),
        }
    }

    /// The String bytes the reference reads with `bytes`/`bytesize`.
    pub fn as_bytes(&self, method: &str) -> Result<&[u8], EngineError> {
        match self {
            Value::Str(bytes, _) => Ok(bytes),
            other => Err(EngineError::NoMethod(format!(
                "undefined method `{method}' for {}",
                other.describe()
            ))),
        }
    }

    /// The Array contents, for `each_with_index`/`length`/`empty?`.
    pub fn as_array(&self, method: &str) -> Result<&[Value], EngineError> {
        match self {
            Value::Array(items) => Ok(items),
            other => Err(EngineError::NoMethod(format!(
                "undefined method `{method}' for {}",
                other.describe()
            ))),
        }
    }

    /// `value.to_s` for a String or Symbol — the enum-name lookup the
    /// Cap'n Proto serializer performs.
    pub fn to_name(&self) -> Option<String> {
        match self {
            Value::Str(bytes, _) => Some(String::from_utf8_lossy(bytes).to_string()),
            Value::Symbol(name) => Some(name.clone()),
            _ => None,
        }
    }

    /// Ruby's `NoMethodError` receiver description: `nil`, `true`,
    /// `3.0`, or `an instance of String`.
    fn describe(&self) -> String {
        match self {
            Value::Nil => "nil".to_string(),
            Value::Bool(v) => v.to_string(),
            Value::Int(v) => v.to_string(),
            Value::Float(v) => v.to_string(),
            Value::Symbol(name) => format!("{name}:Symbol"),
            other => format!("an instance of {}", other.class_name()),
        }
    }
}

/// A Hash key, preserving whether Ruby reached it as a String or a
/// Symbol — `data[field.name]` and `data[field.name.to_sym]` are
/// different lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapKey {
    Str(String),
    Symbol(String),
}

impl MapKey {
    /// The key's name, either way.
    pub fn name(&self) -> &str {
        match self {
            MapKey::Str(name) | MapKey::Symbol(name) => name,
        }
    }

    fn inspect(&self) -> String {
        match self {
            MapKey::Str(name) => format!("{name:?}"),
            MapKey::Symbol(name) => format!(":{name}"),
        }
    }
}

/// A Ruby Hash with insertion order preserved (Ruby Hashes are ordered,
/// and the reference iterates them).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RbMap {
    pub entries: Vec<(MapKey, Value)>,
}

impl RbMap {
    /// `hash[name]` — a String-keyed lookup.
    pub fn get_str(&self, name: &str) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(key, _)| matches!(key, MapKey::Str(k) if k == name))
            .map(|(_, value)| value)
    }

    /// `hash[name.to_sym]` — a Symbol-keyed lookup.
    pub fn get_sym(&self, name: &str) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(key, _)| matches!(key, MapKey::Symbol(k) if k == name))
            .map(|(_, value)| value)
    }

    /// `hash[name] ||= value` — insert unless the String key exists.
    pub fn insert_str(&mut self, name: impl Into<String>, value: Value) {
        let name = name.into();
        if self.get_str(&name).is_none() {
            self.entries.push((MapKey::Str(name), value));
        }
    }

    /// Append a String-keyed entry, replacing an existing one in place
    /// (Ruby Hash assignment keeps the original position).
    pub fn set_str(&mut self, name: impl Into<String>, value: Value) {
        let name = name.into();
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|(key, _)| matches!(key, MapKey::Str(k) if *k == name))
        {
            slot.1 = value;
        } else {
            self.entries.push((MapKey::Str(name), value));
        }
    }

    /// Append a Symbol-keyed entry, replacing an existing one in place.
    pub fn set_sym(&mut self, name: impl Into<String>, value: Value) {
        let name = name.into();
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|(key, _)| matches!(key, MapKey::Symbol(k) if *k == name))
        {
            slot.1 = value;
        } else {
            self.entries.push((MapKey::Symbol(name), value));
        }
    }

    /// `hash.key?(name)` for a String key.
    pub fn has_str(&self, name: &str) -> bool {
        self.get_str(name).is_some()
    }

    /// Iterate the entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &(MapKey, Value)> {
        self.entries.iter()
    }
}

/// A protocol message field: `{"name" => ..., "value" => ...}`, with
/// nested messages flattened into [`Value::Message`].
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub value: Value,
}

impl Field {
    /// Build a field.
    pub fn new(name: impl Into<String>, value: Value) -> Self {
        Field {
            name: name.into(),
            value,
        }
    }

    /// `field.message_field?` — the value is a Hash keyed `"fields"`.
    pub fn message_field(&self) -> bool {
        matches!(self.value, Value::Message(_))
    }

    /// `field.as_message` — the nested field list, or the reference's
    /// `TypeCoercionError` when the value is not a message.
    pub fn as_message(&self) -> Result<&[Field], EngineError> {
        match &self.value {
            Value::Message(fields) => Ok(fields),
            _ => Err(EngineError::TypeCoercion(
                "Field is not a message type".to_string(),
            )),
        }
    }

    /// The first field with this name — `message.find_field(name)`.
    pub fn find<'a>(fields: &'a [Field], name: &str) -> Option<&'a Field> {
        fields.iter().find(|field| field.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthiness_matches_ruby() {
        assert!(!Value::Nil.truthy());
        assert!(!Value::Bool(false).truthy());
        assert!(Value::Int(0).truthy());
        assert!(Value::Str(Vec::new(), Enc::Binary).truthy());
    }

    #[test]
    fn class_names_match_ruby() {
        assert_eq!(Value::Nil.class_name(), "NilClass");
        assert_eq!(Value::Bool(true).class_name(), "TrueClass");
        assert_eq!(Value::Bool(false).class_name(), "FalseClass");
        assert_eq!(Value::Int(1).class_name(), "Integer");
        assert_eq!(Value::Message(Vec::new()).class_name(), "Hash");
    }

    #[test]
    fn as_message_raises_the_reference_message() {
        let field = Field::new("a", Value::Int(1));
        assert_eq!(
            field.as_message().unwrap_err(),
            EngineError::TypeCoercion("Field is not a message type".to_string())
        );
    }

    #[test]
    fn map_lookups_keep_key_kinds_apart() {
        let mut map = RbMap::default();
        map.set_sym("hp", Value::Int(1));
        map.set_str("hp", Value::Int(2));
        assert_eq!(map.get_sym("hp"), Some(&Value::Int(1)));
        assert_eq!(map.get_str("hp"), Some(&Value::Int(2)));
        assert_eq!(map.entries.len(), 2);
    }
}
