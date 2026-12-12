//! FlatBuffers binary format — a port of
//! `lib/unibuf/parsers/flatbuffers/binary_parser.rb` and
//! `lib/unibuf/serializers/flatbuffers/binary_serializer.rb`.
//!
//! Reference: <https://flatbuffers.dev/md__internals.html>
//!
//! FlatBuffers is offset-based: a root offset, per-table vtables for
//! field lookup, inline structs, and length-prefixed strings/vectors.
//! The Ruby code is the algorithmic reference — including the
//! serializer's single-table layout (root offset, table, vtable, then
//! the string section) and its `field_offsets << 0` for anything it
//! cannot write.

use crate::error::EngineError;
use crate::value::{Enc, RbMap, Value};

/// `Models::Flatbuffers::FieldDefinition::SCALAR_TYPES`
pub const SCALAR_TYPES: &[&str] = &[
    "byte", "ubyte", "short", "ushort", "int", "uint", "long", "ulong", "float", "double", "bool",
];

/// A field's type: a scalar or a user type name, or a vector of either.
#[derive(Debug, Clone, PartialEq)]
pub enum FbType {
    Named(String),
    Vector(String),
}

impl FbType {
    /// `field_def.vector?`
    pub fn vector(&self) -> bool {
        matches!(self, FbType::Vector(_))
    }

    /// `field_def.scalar?`
    pub fn scalar(&self) -> bool {
        match self {
            FbType::Named(name) => SCALAR_TYPES.contains(&name.as_str()),
            FbType::Vector(_) => false,
        }
    }

    /// The type name for a non-vector field.
    pub fn name(&self) -> Option<&str> {
        match self {
            FbType::Named(name) => Some(name.as_str()),
            FbType::Vector(_) => None,
        }
    }

    /// `field_def.vector_element_type`
    pub fn element_type(&self) -> Option<&str> {
        match self {
            FbType::Vector(element) => Some(element.as_str()),
            FbType::Named(_) => None,
        }
    }
}

/// One field of a table or struct.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDef {
    pub name: String,
    pub type_: FbType,
}

/// A table or struct definition (`TableDefinition`, `StructDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

/// An enum definition (`Models::Flatbuffers::EnumDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDef {
    pub name: String,
    pub type_: String,
    /// `(name, value)` in declaration order.
    pub values: Vec<(String, i128)>,
}

impl EnumDef {
    /// `enum_def.find_name_by_value(value)` — first name with that value.
    pub fn find_name_by_value(&self, value: i128) -> Option<&str> {
        self.values
            .iter()
            .find(|(_, number)| *number == value)
            .map(|(name, _)| name.as_str())
    }
}

/// What `schema.find_type(name)` resolved to.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeDef<'a> {
    Table(&'a ObjectDef),
    Struct(&'a ObjectDef),
    Enum(&'a EnumDef),
    Union,
}

/// A FlatBuffers schema, flattened from `Models::Flatbuffers::Schema`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub root_type: Option<String>,
    pub tables: Vec<ObjectDef>,
    pub structs: Vec<ObjectDef>,
    pub enums: Vec<EnumDef>,
    pub unions: Vec<String>,
}

impl Schema {
    /// `schema.find_table(name)`
    pub fn find_table(&self, name: &str) -> Option<&ObjectDef> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// `schema.find_struct(name)`
    pub fn find_struct(&self, name: &str) -> Option<&ObjectDef> {
        self.structs.iter().find(|s| s.name == name)
    }

    /// `schema.find_enum(name)`
    pub fn find_enum(&self, name: &str) -> Option<&EnumDef> {
        self.enums.iter().find(|e| e.name == name)
    }

    fn find_union(&self, name: &str) -> bool {
        self.unions.iter().any(|union| union == name)
    }

    /// `schema.find_type(name)` — table, then struct, then enum, then union.
    pub fn find_type(&self, name: &str) -> Option<TypeDef<'_>> {
        if let Some(table) = self.find_table(name) {
            return Some(TypeDef::Table(table));
        }
        if let Some(s) = self.find_struct(name) {
            return Some(TypeDef::Struct(s));
        }
        if let Some(e) = self.find_enum(name) {
            return Some(TypeDef::Enum(e));
        }
        if self.find_union(name) {
            return Some(TypeDef::Union);
        }
        None
    }
}

/// The FlatBuffers binary parser (`Parsers::Flatbuffers::BinaryParser`).
#[derive(Debug, Clone, Copy)]
pub struct BinaryParser<'a> {
    schema: &'a Schema,
}

impl<'a> BinaryParser<'a> {
    /// `BinaryParser.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        BinaryParser { schema }
    }

    /// `#parse(binary_data)` — the root table as a Hash.
    pub fn parse(&self, data: &[u8]) -> Result<Value, EngineError> {
        if data.is_empty() {
            return Err(EngineError::Argument(
                "Binary data cannot be empty".to_string(),
            ));
        }

        // Read root object offset (first 4 bytes)
        let root_offset = Self::read_uint32(data, 0)?;

        // Read root table
        let root_type = self
            .schema
            .root_type
            .as_deref()
            .ok_or_else(|| EngineError::parse("Root type '' not found in schema"))?;
        let root_table_def = self.schema.find_table(root_type).ok_or_else(|| {
            EngineError::parse(format!("Root type '{root_type}' not found in schema"))
        })?;

        match self.read_table(data, i64::from(root_offset), root_table_def)? {
            Some(value) => Ok(value),
            // A zero root offset is a null table; the reference returns nil.
            None => Ok(Value::Nil),
        }
    }

    /// `#read_table`
    fn read_table(
        &self,
        data: &[u8],
        offset: i64,
        table_def: &ObjectDef,
    ) -> Result<Option<Value>, EngineError> {
        if offset == 0 {
            return Ok(None);
        }

        // Read vtable offset (stored as soffset at the table location)
        let vtable_offset = i64::from(Self::read_int32(data, offset)?);
        let vtable_pos = offset
            .checked_sub(vtable_offset)
            .ok_or_else(|| EngineError::parse("vtable offset out of range"))?;

        // Read vtable
        let vtable = self.read_vtable(data, vtable_pos)?;

        // Build object from table fields
        let mut result = RbMap::default();

        for (index, field_def) in table_def.fields.iter().enumerate() {
            // Field index in vtable
            if index >= vtable.field_offsets.len() {
                continue;
            }

            let field_offset = vtable.field_offsets[index];
            if field_offset == 0 {
                continue; // Field not present
            }

            // Calculate absolute position
            let field_pos = offset + i64::from(field_offset);

            // Read field value based on type
            let value = self.read_field_value(data, field_pos, &field_def.type_)?;
            if !value.is_nil() {
                result.set_str(field_def.name.clone(), value);
            }
        }

        Ok(Some(Value::Map(result)))
    }

    /// `#read_vtable`
    fn read_vtable(&self, data: &[u8], pos: i64) -> Result<VTable, EngineError> {
        let vtable_size = Self::read_uint16(data, pos)?;
        let object_size = Self::read_uint16(data, pos + 2)?;

        // Read field offsets (2 bytes each)
        let field_count = (i64::from(vtable_size) - 4) / 2;
        let mut field_offsets = Vec::new();

        for i in 0..field_count.max(0) {
            field_offsets.push(Self::read_uint16(data, pos + 4 + (i * 2))?);
        }

        Ok(VTable {
            vtable_size,
            object_size,
            field_offsets,
        })
    }

    /// `#read_field_value`
    fn read_field_value(
        &self,
        data: &[u8],
        pos: i64,
        type_: &FbType,
    ) -> Result<Value, EngineError> {
        if type_.vector() {
            self.read_vector(data, pos, type_)
        } else if type_.scalar() {
            Self::read_scalar(data, pos, type_.name().expect("a scalar is named"))
        } else if type_.name() == Some("string") {
            Self::read_string(data, pos)
        } else {
            // User type (table, struct, enum)
            self.read_user_type(data, pos, type_)
        }
    }

    /// `#read_vector`
    fn read_vector(&self, data: &[u8], pos: i64, type_: &FbType) -> Result<Value, EngineError> {
        // Vectors are stored as offset to vector data
        let vector_offset = i64::from(Self::read_uoffset32(data, pos)?);
        let vector_pos = pos + vector_offset;

        // Read vector length
        let length = Self::read_uint32(data, vector_pos)?;
        let vector_data_pos = vector_pos + 4;

        let element_type = type_.element_type().unwrap_or_default();

        // Read vector elements
        let mut elements = Vec::new();
        for i in 0..u64::from(length) {
            let element_pos =
                vector_data_pos + (i as i64 * i64::from(Self::element_size(element_type)));
            elements.push(self.read_element(data, element_pos, element_type)?);
        }

        Ok(Value::Array(elements))
    }

    /// `#read_element`
    fn read_element(
        &self,
        data: &[u8],
        pos: i64,
        element_type: &str,
    ) -> Result<Value, EngineError> {
        match element_type {
            "byte" | "ubyte" | "short" | "ushort" | "int" | "uint" | "long" | "ulong" | "float"
            | "double" | "bool" => Self::read_scalar(data, pos, element_type),
            "string" => {
                // String in vector is offset
                let offset = i64::from(Self::read_uoffset32(data, pos)?);
                Self::read_string(data, pos + offset)
            }
            // User type
            other => self.read_user_type(data, pos, &FbType::Named(other.to_string())),
        }
    }

    /// `#element_size`
    pub fn element_size(type_: &str) -> u32 {
        match type_ {
            "byte" | "ubyte" | "bool" => 1,
            "short" | "ushort" => 2,
            "int" | "uint" | "float" => 4,
            "long" | "ulong" | "double" => 8,
            // offset
            "string" => 4,
            // default to offset size
            _ => 4,
        }
    }

    /// `#read_scalar`
    fn read_scalar(data: &[u8], pos: i64, type_: &str) -> Result<Value, EngineError> {
        Ok(match type_ {
            "byte" => Value::Int(i128::from(Self::read_int8(data, pos)?)),
            "ubyte" => Value::Int(i128::from(Self::read_uint8(data, pos)?)),
            "short" => Value::Int(i128::from(Self::read_int16(data, pos)?)),
            "ushort" => Value::Int(i128::from(Self::read_uint16(data, pos)?)),
            "int" => Value::Int(i128::from(Self::read_int32(data, pos)?)),
            "uint" => Value::Int(i128::from(Self::read_uint32(data, pos)?)),
            "long" => Value::Int(i128::from(Self::read_int64(data, pos)?)),
            "ulong" => Value::Int(i128::from(Self::read_uint64(data, pos)?)),
            "float" => Value::Float(f64::from(Self::read_float(data, pos)?)),
            "double" => Value::Float(Self::read_double(data, pos)?),
            "bool" => Value::Bool(Self::read_uint8(data, pos)? != 0),
            other => return Err(EngineError::parse(format!("Unknown scalar type: {other}"))),
        })
    }

    /// `#read_user_type`
    fn read_user_type(&self, data: &[u8], pos: i64, type_: &FbType) -> Result<Value, EngineError> {
        let name = type_.name().unwrap_or_default();
        let type_def = self
            .schema
            .find_type(name)
            .ok_or_else(|| EngineError::parse(format!("Unknown type: {name}")))?;

        match type_def {
            // Table: read via offset
            TypeDef::Table(table_def) => {
                let offset = i64::from(Self::read_uoffset32(data, pos)?);
                Ok(self
                    .read_table(data, pos + offset, table_def)?
                    .unwrap_or(Value::Nil))
            }
            // Struct: read inline
            TypeDef::Struct(struct_def) => self.read_struct(data, pos, struct_def),
            // Enum: read as integer, then resolve the name
            TypeDef::Enum(enum_def) => {
                let value = Self::read_scalar(data, pos, &enum_def.type_)?;
                let number = match value {
                    Value::Int(number) => number,
                    Value::Bool(flag) => i128::from(flag),
                    Value::Float(float) => float as i128,
                    other => {
                        return Err(EngineError::parse(format!(
                            "Unknown scalar type: {} ({other:?})",
                            enum_def.type_
                        )))
                    }
                };
                Ok(match enum_def.find_name_by_value(number) {
                    Some(name) => Value::Str(name.as_bytes().to_vec(), Enc::Utf8),
                    None => Value::Int(number),
                })
            }
            TypeDef::Union => Err(EngineError::parse(format!("Unknown type: {name}"))),
        }
    }

    /// `#read_struct`
    fn read_struct(
        &self,
        data: &[u8],
        pos: i64,
        struct_def: &ObjectDef,
    ) -> Result<Value, EngineError> {
        let mut result = RbMap::default();
        let mut current_pos = pos;

        for field_def in &struct_def.fields {
            let value = if field_def.type_.scalar() {
                Self::read_scalar(
                    data,
                    current_pos,
                    field_def.type_.name().expect("a scalar is named"),
                )?
            } else {
                // Nested struct
                let nested_name = field_def.type_.name().unwrap_or_default();
                let nested_struct = self.schema.find_struct(nested_name).ok_or_else(|| {
                    EngineError::parse(format!("Unknown struct type: {nested_name}"))
                })?;
                self.read_struct(data, current_pos, nested_struct)?
            };

            result.set_str(field_def.name.clone(), value);
            current_pos += i64::from(self.field_size(&field_def.type_)?);
        }

        Ok(Value::Map(result))
    }

    /// `#field_size`
    fn field_size(&self, type_: &FbType) -> Result<u32, EngineError> {
        if type_.scalar() {
            return Ok(Self::element_size(type_.name().expect("a scalar is named")));
        }

        // Nested struct size
        let nested_name = type_.name().unwrap_or_default();
        let nested_struct = self
            .schema
            .find_struct(nested_name)
            .ok_or_else(|| EngineError::parse(format!("Unknown struct type: {nested_name}")))?;

        let mut total = 0u32;
        for field in &nested_struct.fields {
            total = total.saturating_add(self.field_size(&field.type_)?);
        }
        Ok(total)
    }

    /// `#read_string`
    fn read_string(data: &[u8], pos: i64) -> Result<Value, EngineError> {
        // String is stored as offset to string data
        let offset = i64::from(Self::read_uoffset32(data, pos)?);
        let string_pos = pos + offset;

        // Read string length
        let length = Self::read_uint32(data, string_pos)?;

        // Read string data
        let bytes = Self::slice(data, string_pos + 4, u64::from(length))?;

        Ok(Value::Str(bytes.to_vec(), Enc::Utf8))
    }

    // Read methods for the individual integer types

    /// `#read_int8`
    pub fn read_int8(data: &[u8], pos: i64) -> Result<i8, EngineError> {
        Ok(i8::from_le_bytes(Self::array::<1>(data, pos)?))
    }

    /// `#read_uint8`
    pub fn read_uint8(data: &[u8], pos: i64) -> Result<u8, EngineError> {
        Ok(u8::from_le_bytes(Self::array::<1>(data, pos)?))
    }

    /// `#read_int16`
    pub fn read_int16(data: &[u8], pos: i64) -> Result<i16, EngineError> {
        Ok(i16::from_le_bytes(Self::array::<2>(data, pos)?))
    }

    /// `#read_uint16`
    pub fn read_uint16(data: &[u8], pos: i64) -> Result<u16, EngineError> {
        Ok(u16::from_le_bytes(Self::array::<2>(data, pos)?))
    }

    /// `#read_int32`
    pub fn read_int32(data: &[u8], pos: i64) -> Result<i32, EngineError> {
        Ok(i32::from_le_bytes(Self::array::<4>(data, pos)?))
    }

    /// `#read_uint32`
    pub fn read_uint32(data: &[u8], pos: i64) -> Result<u32, EngineError> {
        Ok(u32::from_le_bytes(Self::array::<4>(data, pos)?))
    }

    /// `#read_int64`
    pub fn read_int64(data: &[u8], pos: i64) -> Result<i64, EngineError> {
        Ok(i64::from_le_bytes(Self::array::<8>(data, pos)?))
    }

    /// `#read_uint64`
    pub fn read_uint64(data: &[u8], pos: i64) -> Result<u64, EngineError> {
        Ok(u64::from_le_bytes(Self::array::<8>(data, pos)?))
    }

    /// `#read_float`
    pub fn read_float(data: &[u8], pos: i64) -> Result<f32, EngineError> {
        Ok(f32::from_le_bytes(Self::array::<4>(data, pos)?))
    }

    /// `#read_double`
    pub fn read_double(data: &[u8], pos: i64) -> Result<f64, EngineError> {
        Ok(f64::from_le_bytes(Self::array::<8>(data, pos)?))
    }

    /// `#read_uoffset32`
    fn read_uoffset32(data: &[u8], pos: i64) -> Result<u32, EngineError> {
        Self::read_uint32(data, pos)
    }

    /// Read a fixed-width little-endian value at `pos`.
    fn array<const N: usize>(data: &[u8], pos: i64) -> Result<[u8; N], EngineError> {
        let bytes = Self::slice(data, pos, N as u64)?;
        Ok(<[u8; N]>::try_from(bytes).expect("N bytes just sliced"))
    }

    /// The `@io.seek(pos); @io.read(count)` of the reference, with the
    /// truncated-buffer case reported as a `ParseError`.
    fn slice(data: &[u8], pos: i64, count: u64) -> Result<&[u8], EngineError> {
        if pos < 0 {
            return Err(EngineError::parse(format!(
                "Invalid negative offset: {pos}"
            )));
        }

        let start = pos as usize;
        let end = start
            .checked_add(count as usize)
            .ok_or_else(|| EngineError::parse("offset out of range"))?;

        data.get(start..end).ok_or_else(|| {
            EngineError::parse(format!(
                "Unexpected end of data reading {count} bytes at offset {start}"
            ))
        })
    }
}

/// A parsed vtable (`#read_vtable`'s Hash).
struct VTable {
    vtable_size: u16,
    object_size: u16,
    field_offsets: Vec<u16>,
}

/// The FlatBuffers binary serializer
/// (`Serializers::Flatbuffers::BinarySerializer`).#[derive(Debug, Clone, Copy)]
pub struct BinarySerializer<'a> {
    schema: &'a Schema,
}

/// One string written into the out-of-line string section.
struct StringSlot {
    start_in_string_section: usize,
}

impl<'a> BinarySerializer<'a> {
    /// `Serializers::Flatbuffers::BinarySerializer.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        BinarySerializer { schema }
    }

    /// `#serialize(data)` — the buffer, starting with the root offset.
    pub fn serialize(&self, data: &RbMap) -> Result<Vec<u8>, EngineError> {
        let root_type = self.schema.root_type.as_deref().ok_or_else(|| {
            EngineError::serialization("Root type '' not found in schema".to_string())
        })?;
        let root_table_def = self.schema.find_table(root_type).ok_or_else(|| {
            EngineError::serialization(format!("Root type '{root_type}' not found in schema"))
        })?;

        // Serialize table and collect parts
        let table_parts = self.serialize_table(data, root_table_def)?;

        // Calculate positions: the root offset is 4 (after itself)
        let root_offset = 4u32;

        // Build final buffer
        let mut buffer = Vec::with_capacity(4 + table_parts.len());
        buffer.extend_from_slice(&root_offset.to_le_bytes());
        buffer.extend_from_slice(&table_parts);

        Ok(buffer)
    }

    /// `#serialize_table`
    fn serialize_table(&self, data: &RbMap, table_def: &ObjectDef) -> Result<Vec<u8>, EngineError> {
        // PHASE 1: Write strings (out-of-line data)
        let mut string_data: Vec<(usize, StringSlot)> = Vec::new();
        let mut string_bytes_total: Vec<u8> = Vec::new();

        for (index, field_def) in table_def.fields.iter().enumerate() {
            let value = data.get_str(&field_def.name);
            let is_string = field_def.type_.name() == Some("string");
            let Some(value) = value.filter(|value| value.truthy()) else {
                continue;
            };
            if !is_string {
                continue;
            }

            // Serialize string
            let mut str_bytes: Vec<u8> = Vec::new();
            let content = value.as_bytes("bytesize")?;
            str_bytes.extend_from_slice(&(content.len() as u32).to_le_bytes()); // length
            str_bytes.extend_from_slice(content); // content
            str_bytes.push(0); // null terminator

            // Align to 4
            while str_bytes.len() % 4 != 0 {
                str_bytes.push(0);
            }

            string_data.push((
                index,
                StringSlot {
                    start_in_string_section: string_bytes_total.len(),
                },
            ));
            string_bytes_total.extend_from_slice(&str_bytes);
        }

        // PHASE 2: Build table
        let mut table_bytes: Vec<u8> = Vec::new();

        // Reserve vtable offset
        table_bytes.extend_from_slice(&[0, 0, 0, 0]);

        // Calculate vtable size
        let vtable_size = 4 + (table_def.fields.len() * 2);

        // Write fields
        let mut field_offsets: Vec<u16> = Vec::new();
        let mut current_pos = 4usize; // Start after vtable offset

        for (index, field_def) in table_def.fields.iter().enumerate() {
            let value = data.get_str(&field_def.name);

            let Some(value) = value else {
                field_offsets.push(0);
                continue;
            };

            if value.is_nil() {
                field_offsets.push(0);
            } else if field_def.type_.scalar() {
                field_offsets.push(u16::try_from(current_pos).unwrap_or(u16::MAX));
                // Write scalar value
                match field_def.type_.name().expect("a scalar is named") {
                    "byte" => {
                        table_bytes.extend_from_slice(&(value.as_int("pack")? as i8).to_le_bytes());
                        current_pos += 1;
                    }
                    "ubyte" | "bool" => {
                        // true/false coerce; anything else is written as-is
                        let scalar = match value {
                            Value::Bool(flag) => i128::from(*flag),
                            other => other.as_int("pack")?,
                        };
                        table_bytes.push((scalar & 0xFF) as u8);
                        current_pos += 1;
                    }
                    "short" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as i16).to_le_bytes());
                        current_pos += 2;
                    }
                    "ushort" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as u16).to_le_bytes());
                        current_pos += 2;
                    }
                    "int" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as i32).to_le_bytes());
                        current_pos += 4;
                    }
                    "uint" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as u32).to_le_bytes());
                        current_pos += 4;
                    }
                    "long" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as i64).to_le_bytes());
                        current_pos += 8;
                    }
                    "ulong" => {
                        table_bytes
                            .extend_from_slice(&(value.as_int("pack")? as u64).to_le_bytes());
                        current_pos += 8;
                    }
                    "float" => {
                        table_bytes.extend_from_slice(&(value.as_float()? as f32).to_le_bytes());
                        current_pos += 4;
                    }
                    "double" => {
                        table_bytes.extend_from_slice(&value.as_float()?.to_le_bytes());
                        current_pos += 8;
                    }
                    other => {
                        return Err(EngineError::serialization(format!(
                            "Unknown scalar type: {other}"
                        )))
                    }
                }
            } else if field_def.type_.name() == Some("string")
                && string_data.iter().any(|(i, _)| *i == index)
            {
                field_offsets.push(u16::try_from(current_pos).unwrap_or(u16::MAX));
                // Calculate uoffset from the field position to the string
                let slot = string_data
                    .iter()
                    .find(|(i, _)| *i == index)
                    .map(|(_, slot)| slot)
                    .expect("just checked the string is staged");
                let table_size = table_bytes.len() + 4; // +4 for the remaining field
                let string_abs_pos = 4 + table_size + vtable_size + slot.start_in_string_section;
                // uoffset from the field position in the final buffer
                let field_abs_pos = 4 + current_pos;
                let uoffset = string_abs_pos as i64 - field_abs_pos as i64;
                table_bytes.extend_from_slice(&(uoffset as u32).to_le_bytes());
                current_pos += 4;
            } else {
                field_offsets.push(0);
            }
        }

        // PHASE 3: Build vtable
        let mut vtable_bytes: Vec<u8> = Vec::new();
        let object_size = table_bytes.len();

        vtable_bytes.extend_from_slice(&(vtable_size as u16).to_le_bytes());
        vtable_bytes.extend_from_slice(&(object_size as u16).to_le_bytes());
        for offset in &field_offsets {
            vtable_bytes.extend_from_slice(&offset.to_le_bytes());
        }

        // Patch vtable offset
        let vtable_offset = -(object_size as i32);
        table_bytes[0..4].copy_from_slice(&vtable_offset.to_le_bytes());

        // Return table + vtable + strings
        table_bytes.extend_from_slice(&vtable_bytes);
        table_bytes.extend_from_slice(&string_bytes_total);
        Ok(table_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monster_schema() -> Schema {
        Schema {
            root_type: Some("Monster".to_string()),
            tables: vec![ObjectDef {
                name: "Monster".to_string(),
                fields: vec![
                    FieldDef {
                        name: "hp".to_string(),
                        type_: FbType::Named("int".to_string()),
                    },
                    FieldDef {
                        name: "name".to_string(),
                        type_: FbType::Named("string".to_string()),
                    },
                ],
            }],
            structs: Vec::new(),
            enums: Vec::new(),
            unions: Vec::new(),
        }
    }

    fn data(entries: &[(&str, Value)]) -> RbMap {
        let mut map = RbMap::default();
        for (name, value) in entries {
            map.set_str(*name, value.clone());
        }
        map
    }

    #[test]
    fn serializes_then_parses_a_table() {
        let schema = monster_schema();
        let buffer = BinarySerializer::new(&schema)
            .serialize(&data(&[
                ("hp", Value::Int(150)),
                ("name", Value::Str(b"Dragon".to_vec(), Enc::Utf8)),
            ]))
            .unwrap();

        let parsed = BinaryParser::new(&schema).parse(&buffer).unwrap();
        let Value::Map(map) = parsed else {
            panic!("expected a table, got {parsed:?}");
        };

        assert_eq!(map.get_str("hp"), Some(&Value::Int(150)));
        assert_eq!(
            map.get_str("name"),
            Some(&Value::Str(b"Dragon".to_vec(), Enc::Utf8))
        );
    }

    #[test]
    fn an_absent_field_stays_absent() {
        let schema = monster_schema();
        let buffer = BinarySerializer::new(&schema)
            .serialize(&data(&[("hp", Value::Int(50))]))
            .unwrap();

        let parsed = BinaryParser::new(&schema).parse(&buffer).unwrap();
        let Value::Map(map) = parsed else {
            panic!("expected a table, got {parsed:?}");
        };

        assert_eq!(map.get_str("hp"), Some(&Value::Int(50)));
        assert_eq!(map.get_str("name"), None);
    }

    #[test]
    fn the_buffer_starts_with_the_root_offset() {
        let schema = monster_schema();
        let buffer = BinarySerializer::new(&schema)
            .serialize(&data(&[("hp", Value::Int(1))]))
            .unwrap();

        assert_eq!(&buffer[0..4], &[4, 0, 0, 0]);
    }

    #[test]
    fn a_missing_root_type_raises_the_reference_message() {
        let schema = Schema::default();
        assert_eq!(
            BinarySerializer::new(&schema)
                .serialize(&RbMap::default())
                .unwrap_err(),
            EngineError::serialization("Root type '' not found in schema".to_string())
        );
    }

    #[test]
    fn empty_data_raises_argument_error() {
        assert_eq!(
            BinaryParser::new(&monster_schema()).parse(&[]).unwrap_err(),
            EngineError::Argument("Binary data cannot be empty".to_string())
        );
    }

    #[test]
    fn truncated_data_raises_parse_error() {
        let data = [4u8, 0, 0, 0];
        let err = BinaryParser::new(&monster_schema())
            .parse(&data)
            .unwrap_err();
        assert!(matches!(err, EngineError::Parse(_)), "{err:?}");
    }

    #[test]
    fn reads_every_scalar_width() {
        let mut data = Vec::new();
        data.push(0xFF); // byte -1
        data.extend_from_slice(&0xFFFFu16.to_le_bytes()); // short -1
        data.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // int -1
        data.extend_from_slice(&0xFFFF_FFFF_FFFF_FFFFu64.to_le_bytes()); // long -1
        data.extend_from_slice(&1.5f32.to_le_bytes()); // float
        data.extend_from_slice(&2.5f64.to_le_bytes()); // double
        data.push(1); // bool

        assert_eq!(
            BinaryParser::read_scalar(&data, 0, "byte").unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 1, "short").unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 3, "int").unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 7, "long").unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 15, "float").unwrap(),
            Value::Float(1.5)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 19, "double").unwrap(),
            Value::Float(2.5)
        );
        assert_eq!(
            BinaryParser::read_scalar(&data, 27, "bool").unwrap(),
            Value::Bool(true)
        );
    }

    #[test]
    fn element_sizes_match_the_reference() {
        assert_eq!(BinaryParser::element_size("byte"), 1);
        assert_eq!(BinaryParser::element_size("ubyte"), 1);
        assert_eq!(BinaryParser::element_size("bool"), 1);
        assert_eq!(BinaryParser::element_size("short"), 2);
        assert_eq!(BinaryParser::element_size("int"), 4);
        assert_eq!(BinaryParser::element_size("float"), 4);
        assert_eq!(BinaryParser::element_size("long"), 8);
        assert_eq!(BinaryParser::element_size("double"), 8);
        assert_eq!(BinaryParser::element_size("string"), 4);
        assert_eq!(BinaryParser::element_size("Monster"), 4);
    }

    #[test]
    fn enum_values_resolve_to_names() {
        let schema = Schema {
            root_type: Some("Monster".to_string()),
            tables: vec![ObjectDef {
                name: "Monster".to_string(),
                fields: vec![FieldDef {
                    name: "color".to_string(),
                    type_: FbType::Named("Color".to_string()),
                }],
            }],
            structs: Vec::new(),
            enums: vec![EnumDef {
                name: "Color".to_string(),
                type_: "byte".to_string(),
                values: vec![("Red".to_string(), 0), ("Green".to_string(), 1)],
            }],
            unions: Vec::new(),
        };

        let data = [1u8];
        let value = BinaryParser::new(&schema)
            .read_user_type(&data, 0, &FbType::Named("Color".to_string()))
            .unwrap();
        assert_eq!(value, Value::Str(b"Green".to_vec(), Enc::Utf8));

        // A value with no name comes back as the integer.
        let data = [9u8];
        let value = BinaryParser::new(&schema)
            .read_user_type(&data, 0, &FbType::Named("Color".to_string()))
            .unwrap();
        assert_eq!(value, Value::Int(9));
    }

    #[test]
    fn a_union_type_is_unknown_to_the_parser() {
        let schema = Schema {
            root_type: None,
            tables: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            unions: vec!["Any".to_string()],
        };

        let err = BinaryParser::new(&schema)
            .read_user_type(&[0, 0, 0, 0], 0, &FbType::Named("Any".to_string()))
            .unwrap_err();
        assert_eq!(err, EngineError::parse("Unknown type: Any"));
    }
}
