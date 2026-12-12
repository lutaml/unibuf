//! Protocol Buffers binary (wire) format — a port of
//! `lib/unibuf/parsers/binary/wire_format_parser.rb` and
//! `lib/unibuf/serializers/binary_serializer.rb`.
//!
//! Reference: <https://protobuf.dev/programming-guides/encoding/>
//!
//! The Ruby code is the algorithmic reference: every branch, message
//! and quirk is ported as written — including the two the specs pin
//! down. Unknown fields are skipped *without* consuming their payload,
//! and a negative varint encodes to nothing, because the reference
//! loops `while value.positive?`.

use crate::error::EngineError;
use crate::value::{Enc, Field, Value};

/// Wire types.
pub const WIRE_TYPE_VARINT: i128 = 0;
pub const WIRE_TYPE_64BIT: i128 = 1;
pub const WIRE_TYPE_LENGTH_DELIMITED: i128 = 2;
pub const WIRE_TYPE_32BIT: i128 = 5;

/// `Models::FieldDefinition::SCALAR_TYPES`
pub const SCALAR_TYPES: &[&str] = &[
    "double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32",
    "fixed64", "sfixed32", "sfixed64", "bool", "string", "bytes",
];

/// One field definition of a proto3 message.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDef {
    pub name: String,
    pub number: Option<i128>,
    pub type_: String,
    pub label: Option<String>,
    /// Whether the field carries `key_type`/`value_type` (a map field).
    pub map: bool,
}

impl FieldDef {
    /// `field_def.scalar_type?`
    pub fn scalar_type(&self) -> bool {
        SCALAR_TYPES.contains(&self.type_.as_str())
    }

    /// `field_def.message_type?`
    pub fn message_type(&self) -> bool {
        !self.scalar_type() && !self.map
    }

    /// `field_def.repeated?`
    pub fn repeated(&self) -> bool {
        self.label.as_deref() == Some("repeated")
    }

    /// `field_def.optional?`
    pub fn optional(&self) -> bool {
        matches!(self.label.as_deref(), None | Some("optional"))
    }

    /// `field_def.required?`
    pub fn required(&self) -> bool {
        self.label.as_deref() == Some("required")
    }
}

/// One message definition of a proto3 schema.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

impl MessageDef {
    /// `msg_def.find_field_by_number(number)` — first match wins.
    pub fn find_field_by_number(&self, number: i128) -> Option<&FieldDef> {
        self.fields
            .iter()
            .find(|field| field.number == Some(number))
    }

    /// `msg_def.find_field(name)` — first match wins.
    pub fn find_field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// A proto3 schema, flattened from `Models::Schema`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub messages: Vec<MessageDef>,
}

impl Schema {
    /// `schema.find_message(name)`
    pub fn find_message(&self, name: Option<&str>) -> Option<&MessageDef> {
        let name = name?;
        self.messages.iter().find(|message| message.name == name)
    }

    /// The entry-point rule both the parser and the serializer use:
    /// the only message when no type was named, else a lookup.
    pub fn find_message_definition(
        &self,
        type_name: Option<&str>,
    ) -> Result<&MessageDef, EngineError> {
        if type_name.is_none() && self.messages.len() == 1 {
            return Ok(&self.messages[0]);
        }

        self.find_message(type_name).ok_or_else(|| {
            EngineError::Argument(
                "Message type required or schema must have exactly one message".to_string(),
            )
        })
    }
}

/// The wire-format parser (`Parsers::Binary::WireFormatParser`).
#[derive(Debug, Clone, Copy)]
pub struct WireFormatParser<'a> {
    schema: &'a Schema,
}

impl<'a> WireFormatParser<'a> {
    /// `WireFormatParser.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        WireFormatParser { schema }
    }

    /// `#parse(binary_data, message_type: nil)` — returns the message's
    /// fields, ready to wrap in `Models::Message`.
    pub fn parse(
        &self,
        data: &[u8],
        message_type: Option<&str>,
    ) -> Result<Vec<Field>, EngineError> {
        if data.is_empty() {
            return Err(EngineError::Argument(
                "Binary data cannot be empty".to_string(),
            ));
        }

        let msg_def = self.schema.find_message_definition(message_type)?;

        self.parse_fields(data, msg_def)
    }

    /// `#parse_fields` — walks the wire tags until the buffer ends.
    fn parse_fields(&self, data: &[u8], msg_def: &MessageDef) -> Result<Vec<Field>, EngineError> {
        let mut fields = Vec::new();
        let mut pos = 0usize;

        while pos < data.len() {
            // Read field tag
            let tag = read_varint(data, &mut pos)?;
            let field_number = tag >> 3;
            let wire_type = tag & 0x7;

            // Find field definition — unknown fields are skipped, and
            // the reference does not consume their payload.
            let Some(field_def) = msg_def.find_field_by_number(field_number) else {
                continue;
            };

            let value = self.parse_field_value(data, &mut pos, wire_type, field_def)?;

            fields.push(Field::new(field_def.name.clone(), value));
        }

        Ok(fields)
    }

    /// `#parse_field_value`
    fn parse_field_value(
        &self,
        data: &[u8],
        pos: &mut usize,
        wire_type: i128,
        field_def: &FieldDef,
    ) -> Result<Value, EngineError> {
        match wire_type {
            WIRE_TYPE_VARINT => self.parse_varint_value(data, pos, field_def),
            WIRE_TYPE_64BIT => Self::parse_64bit_value(data, pos, field_def),
            WIRE_TYPE_LENGTH_DELIMITED => self.parse_length_delimited_value(data, pos, field_def),
            WIRE_TYPE_32BIT => Self::parse_32bit_value(data, pos, field_def),
            other => Err(EngineError::parse(format!(
                "Unsupported wire type: {other}"
            ))),
        }
    }

    /// `#parse_varint_value`
    fn parse_varint_value(
        &self,
        data: &[u8],
        pos: &mut usize,
        field_def: &FieldDef,
    ) -> Result<Value, EngineError> {
        let value = read_varint(data, pos)?;

        Ok(match field_def.type_.as_str() {
            "bool" => Value::Bool(value != 0),
            "int32" | "int64" | "uint32" | "uint64" => Value::Int(value),
            "sint32" | "sint64" => Value::Int(decode_zigzag(value)),
            _ => Value::Int(value),
        })
    }

    /// `#parse_64bit_value`
    fn parse_64bit_value(
        data: &[u8],
        pos: &mut usize,
        field_def: &FieldDef,
    ) -> Result<Value, EngineError> {
        let bytes = take(data, pos, 8)
            .ok_or_else(|| EngineError::parse("Unexpected EOF reading 64-bit value"))?;
        let little_endian = <[u8; 8]>::try_from(bytes).expect("8 bytes just taken");

        Ok(match field_def.type_.as_str() {
            "fixed64" => Value::Int(u64::from_le_bytes(little_endian) as i128),
            "sfixed64" => Value::Int(i64::from_le_bytes(little_endian) as i128),
            "double" => Value::Float(f64::from_le_bytes(little_endian)),
            _ => Value::Int(u64::from_le_bytes(little_endian) as i128),
        })
    }

    /// `#parse_32bit_value`
    fn parse_32bit_value(
        data: &[u8],
        pos: &mut usize,
        field_def: &FieldDef,
    ) -> Result<Value, EngineError> {
        let bytes = take(data, pos, 4)
            .ok_or_else(|| EngineError::parse("Unexpected EOF reading 32-bit value"))?;
        let little_endian = <[u8; 4]>::try_from(bytes).expect("4 bytes just taken");

        Ok(match field_def.type_.as_str() {
            "fixed32" => Value::Int(u32::from_le_bytes(little_endian) as i128),
            "sfixed32" => Value::Int(i32::from_le_bytes(little_endian) as i128),
            "float" => Value::Float(f32::from_le_bytes(little_endian) as f64),
            _ => Value::Int(u32::from_le_bytes(little_endian) as i128),
        })
    }

    /// `#parse_length_delimited_value`
    fn parse_length_delimited_value(
        &self,
        data: &[u8],
        pos: &mut usize,
        field_def: &FieldDef,
    ) -> Result<Value, EngineError> {
        let length = read_varint(data, pos)?;
        let length = usize::try_from(length)
            .map_err(|_| EngineError::parse("Unexpected EOF reading length-delimited value"))?;
        let bytes = take(data, pos, length)
            .ok_or_else(|| EngineError::parse("Unexpected EOF reading length-delimited value"))?;

        Ok(match field_def.type_.as_str() {
            "string" => Value::Str(bytes.to_vec(), Enc::Utf8),
            "bytes" => Value::Str(bytes.to_vec(), Enc::Binary),
            type_name => match self.schema.find_message(Some(type_name)) {
                // Embedded message
                Some(nested_msg_def) => {
                    let nested = self.parse_fields(bytes, nested_msg_def)?;
                    Value::Message(nested)
                }
                None => Value::Str(bytes.to_vec(), Enc::Binary),
            },
        })
    }
}

/// The wire-format serializer (`Serializers::BinarySerializer`).
#[derive(Debug, Clone, Copy)]
pub struct BinarySerializer<'a> {
    schema: &'a Schema,
}

impl<'a> BinarySerializer<'a> {
    /// `BinarySerializer.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        BinarySerializer { schema }
    }

    /// `#serialize(message, message_type: nil)` — returns the wire bytes.
    pub fn serialize(
        &self,
        message: &[Field],
        message_type: Option<&str>,
    ) -> Result<Vec<u8>, EngineError> {
        let msg_def = self.schema.find_message_definition(message_type)?;

        let mut output = Vec::new();
        self.serialize_fields(message, msg_def, &mut output)?;
        Ok(output)
    }

    /// `#serialize_fields`
    fn serialize_fields(
        &self,
        message: &[Field],
        msg_def: &MessageDef,
        output: &mut Vec<u8>,
    ) -> Result<(), EngineError> {
        for field in message {
            // Find field definition — unknown fields are skipped.
            let Some(field_def) = msg_def.find_field(&field.name) else {
                continue;
            };

            if let Some(encoded) = self.encode_field(field, field_def)? {
                output.extend_from_slice(&encoded);
            }
        }

        Ok(())
    }

    /// `#encode_field`
    fn encode_field(
        &self,
        field: &Field,
        field_def: &FieldDef,
    ) -> Result<Option<Vec<u8>>, EngineError> {
        let wire_type = Self::wire_type_for_field(field_def);

        // Encode tag (field_number << 3) | wire_type
        let number = field_def
            .number
            .ok_or_else(|| EngineError::NoMethod("undefined method `<<' for nil".to_string()))?;
        let tag = (number << 3) | wire_type;
        let mut output = encode_varint(tag)?;

        output.extend_from_slice(&self.encode_field_value(field, field_def, wire_type)?);

        Ok(Some(output))
    }

    /// `#wire_type_for_field`
    fn wire_type_for_field(field_def: &FieldDef) -> i128 {
        match field_def.type_.as_str() {
            "bool" | "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" => {
                WIRE_TYPE_VARINT
            }
            "fixed64" | "sfixed64" | "double" => WIRE_TYPE_64BIT,
            "string" | "bytes" => WIRE_TYPE_LENGTH_DELIMITED,
            "fixed32" | "sfixed32" | "float" => WIRE_TYPE_32BIT,
            // Assume it's a message type
            _ => WIRE_TYPE_LENGTH_DELIMITED,
        }
    }

    /// `#encode_field_value`
    fn encode_field_value(
        &self,
        field: &Field,
        field_def: &FieldDef,
        wire_type: i128,
    ) -> Result<Vec<u8>, EngineError> {
        match wire_type {
            WIRE_TYPE_VARINT => Self::encode_varint_value(field, field_def),
            WIRE_TYPE_64BIT => Self::encode_64bit_value(field, field_def),
            WIRE_TYPE_LENGTH_DELIMITED => self.encode_length_delimited_value(field, field_def),
            WIRE_TYPE_32BIT => Self::encode_32bit_value(field, field_def),
            other => Err(EngineError::serialization(format!(
                "Unsupported wire type: {other}"
            ))),
        }
    }

    /// `#encode_varint_value`
    fn encode_varint_value(field: &Field, field_def: &FieldDef) -> Result<Vec<u8>, EngineError> {
        let value = &field.value;

        match field_def.type_.as_str() {
            "bool" => encode_varint(i128::from(value.truthy())),
            "int32" | "int64" | "uint32" | "uint64" => encode_varint(value.as_int("|")?),
            "sint32" => encode_varint(encode_zigzag_32(value.as_int("<<")?)),
            "sint64" => encode_varint(encode_zigzag_64(value.as_int("<<")?)),
            _ => encode_varint(value.as_int("|")?),
        }
    }

    /// `#encode_64bit_value`
    fn encode_64bit_value(field: &Field, field_def: &FieldDef) -> Result<Vec<u8>, EngineError> {
        let value = &field.value;

        Ok(match field_def.type_.as_str() {
            "fixed64" => (value.as_int("pack")? as u64).to_le_bytes().to_vec(),
            "sfixed64" => (value.as_int("pack")? as i64).to_le_bytes().to_vec(),
            "double" => value.as_float()?.to_le_bytes().to_vec(),
            _ => (value.as_int("pack")? as u64).to_le_bytes().to_vec(),
        })
    }

    /// `#encode_32bit_value`
    fn encode_32bit_value(field: &Field, field_def: &FieldDef) -> Result<Vec<u8>, EngineError> {
        let value = &field.value;

        Ok(match field_def.type_.as_str() {
            "fixed32" => (value.as_int("pack")? as u32).to_le_bytes().to_vec(),
            "sfixed32" => (value.as_int("pack")? as i32).to_le_bytes().to_vec(),
            "float" => (value.as_float()? as f32).to_le_bytes().to_vec(),
            _ => (value.as_int("pack")? as u32).to_le_bytes().to_vec(),
        })
    }

    /// `#encode_length_delimited_value`
    fn encode_length_delimited_value(
        &self,
        field: &Field,
        field_def: &FieldDef,
    ) -> Result<Vec<u8>, EngineError> {
        let value = &field.value;

        match field_def.type_.as_str() {
            "string" | "bytes" => {
                // The reference re-encodes strings as UTF-8, which does
                // not change the bytes on the wire.
                let bytes = value.as_bytes("bytesize")?;
                let mut output = encode_varint(bytes.len() as i128)?;
                output.extend_from_slice(bytes);
                Ok(output)
            }
            type_name => {
                // Embedded message
                let nested_msg = field.as_message()?;
                let nested_msg_def =
                    self.schema.find_message(Some(type_name)).ok_or_else(|| {
                        EngineError::serialization(format!("Unknown message type: {type_name}"))
                    })?;

                let mut nested_bytes = Vec::new();
                self.serialize_fields(nested_msg, nested_msg_def, &mut nested_bytes)?;
                let mut output = encode_varint(nested_bytes.len() as i128)?;
                output.extend_from_slice(&nested_bytes);
                Ok(output)
            }
        }
    }
}

/// `#read_varint` — variable-length integer, up to the reference's
/// 64-bit shift ceiling.
pub fn read_varint(data: &[u8], pos: &mut usize) -> Result<i128, EngineError> {
    let mut result: i128 = 0;
    let mut shift = 0u32;

    loop {
        let Some(&byte) = data.get(*pos) else {
            return Err(EngineError::parse(
                "Unexpected EOF reading varint: end of file reached",
            ));
        };
        *pos += 1;

        result |= i128::from(byte & 0x7F) << shift;

        if byte & 0x80 == 0 {
            break;
        }

        shift += 7;
        if shift >= 64 {
            return Err(EngineError::parse("Varint too long"));
        }
    }

    Ok(result)
}

/// `#encode_varint` — `"\x00"` for zero, and nothing at all for a
/// negative value (the reference loops `while value.positive?`).
pub fn encode_varint(value: i128) -> Result<Vec<u8>, EngineError> {
    if value == 0 {
        return Ok(vec![0]);
    }

    let mut output = Vec::new();
    let mut value = value;

    while value > 0 {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value > 0 {
            byte |= 0x80;
        }
        output.push(byte);
    }

    Ok(output)
}

/// `#decode_zigzag_32` / `#decode_zigzag_64`
fn decode_zigzag(value: i128) -> i128 {
    (value >> 1) ^ -(value & 1)
}

/// `#encode_zigzag_32`
fn encode_zigzag_32(value: i128) -> i128 {
    (value << 1) ^ (value >> 31)
}

/// `#encode_zigzag_64`
fn encode_zigzag_64(value: i128) -> i128 {
    (value << 1) ^ (value >> 63)
}

/// Take `count` bytes at `pos`, advancing it; `None` when the buffer
/// ends first (the reference's short `io.read`).
fn take<'d>(data: &'d [u8], pos: &mut usize, count: usize) -> Option<&'d [u8]> {
    let end = pos.checked_add(count)?;
    if end > data.len() {
        return None;
    }

    let slice = &data[*pos..end];
    *pos = end;
    Some(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_with(fields: Vec<FieldDef>) -> Schema {
        Schema {
            messages: vec![MessageDef {
                name: "Test".to_string(),
                fields,
            }],
        }
    }

    fn field(name: &str, number: i128, type_: &str) -> FieldDef {
        FieldDef {
            name: name.to_string(),
            number: Some(number),
            type_: type_.to_string(),
            label: None,
            map: false,
        }
    }

    #[test]
    fn varint_round_trip() {
        for value in [0i128, 1, 127, 128, 300, 3_000, u64::MAX as i128] {
            let encoded = encode_varint(value).unwrap();
            let mut pos = 0;
            assert_eq!(read_varint(&encoded, &mut pos).unwrap(), value);
            assert_eq!(pos, encoded.len());
        }
    }

    #[test]
    fn varint_matches_the_reference_bytes() {
        assert_eq!(encode_varint(300).unwrap(), vec![0xAC, 0x02]);
        assert_eq!(encode_varint(0).unwrap(), vec![0x00]);
        // The reference emits nothing for a negative value.
        assert_eq!(encode_varint(-1).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn varint_too_long_raises() {
        let data = [0xFFu8; 11];
        let mut pos = 0;
        assert_eq!(
            read_varint(&data, &mut pos).unwrap_err(),
            EngineError::parse("Varint too long")
        );
    }

    #[test]
    fn zigzag_is_symmetric() {
        for value in [-1i128, 0, 1, -64, 63, i32::MIN as i128, i32::MAX as i128] {
            assert_eq!(decode_zigzag(encode_zigzag_32(value)), value);
            assert_eq!(decode_zigzag(encode_zigzag_64(value)), value);
        }
    }

    #[test]
    fn parses_every_scalar_wire_type() {
        let schema = schema_with(vec![
            field("a", 1, "int32"),
            field("b", 2, "sint32"),
            field("c", 3, "fixed32"),
            field("d", 4, "float"),
            field("e", 5, "fixed64"),
            field("f", 6, "double"),
            field("g", 7, "string"),
            field("h", 8, "bytes"),
            field("i", 9, "bool"),
        ]);

        let mut data = Vec::new();
        data.extend_from_slice(&[0x08, 150, 0x01]); // a: int32 150
        data.extend_from_slice(&[0x10, 0x01]); // b: sint32 -1
        data.extend_from_slice(&[0x1D]); // c: fixed32
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&[0x25]); // d: float
        data.extend_from_slice(&3.5f32.to_le_bytes());
        data.extend_from_slice(&[0x29]); // e: fixed64
        data.extend_from_slice(&2u64.to_le_bytes());
        data.extend_from_slice(&[0x31]); // f: double
        data.extend_from_slice(&1.5f64.to_le_bytes());
        data.extend_from_slice(&[0x3A, 0x02]); // g: string "hi"
        data.extend_from_slice(b"hi");
        data.extend_from_slice(&[0x42, 0x02]); // h: bytes
        data.extend_from_slice(&[0xDE, 0xAD]);
        data.extend_from_slice(&[0x48, 0x01]); // i: bool true

        let fields = WireFormatParser::new(&schema).parse(&data, None).unwrap();
        assert_eq!(fields[0].value, Value::Int(150));
        assert_eq!(fields[1].value, Value::Int(-1));
        assert_eq!(fields[2].value, Value::Int(1));
        assert_eq!(fields[3].value, Value::Float(3.5f32 as f64));
        assert_eq!(fields[4].value, Value::Int(2));
        assert_eq!(fields[5].value, Value::Float(1.5));
        assert_eq!(fields[6].value, Value::Str(b"hi".to_vec(), Enc::Utf8));
        assert_eq!(fields[7].value, Value::Str(vec![0xDE, 0xAD], Enc::Binary));
        assert_eq!(fields[8].value, Value::Bool(true));
    }

    #[test]
    fn serializes_every_scalar_wire_type() {
        let schema = schema_with(vec![
            field("a", 1, "int32"),
            field("b", 2, "sint32"),
            field("c", 3, "fixed32"),
            field("d", 4, "float"),
            field("g", 7, "string"),
            field("i", 9, "bool"),
        ]);

        let message = vec![
            Field::new("a", Value::Int(150)),
            Field::new("b", Value::Int(-1)),
            Field::new("c", Value::Int(1)),
            Field::new("d", Value::Float(3.5)),
            Field::new("g", Value::Str(b"hi".to_vec(), Enc::Utf8)),
            Field::new("i", Value::Bool(true)),
        ];

        let bytes = BinarySerializer::new(&schema)
            .serialize(&message, None)
            .unwrap();

        let fields = WireFormatParser::new(&schema).parse(&bytes, None).unwrap();
        assert_eq!(fields[0].value, Value::Int(150));
        assert_eq!(fields[1].value, Value::Int(-1));
        assert_eq!(fields[2].value, Value::Int(1));
        assert_eq!(fields[3].value, Value::Float(3.5f32 as f64));
        assert_eq!(fields[4].value, Value::Str(b"hi".to_vec(), Enc::Utf8));
        assert_eq!(fields[5].value, Value::Bool(true));
    }

    #[test]
    fn skips_unknown_fields_without_consuming_them() {
        // Field 2 is not in the schema: the reference reads its tag and
        // loops, so the payload is re-read as the next tag.
        let schema = schema_with(vec![field("a", 1, "int32")]);
        let data = [0x08, 0x2A, 0x10, 0x01];

        let fields = WireFormatParser::new(&schema).parse(&data, None).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].value, Value::Int(42));
    }

    #[test]
    fn unsupported_wire_type_raises_the_reference_message() {
        let schema = schema_with(vec![field("a", 1, "int32")]);
        // tag = (1 << 3) | 3 — the deprecated START_GROUP type.
        let data = [0x0B];

        assert_eq!(
            WireFormatParser::new(&schema)
                .parse(&data, None)
                .unwrap_err(),
            EngineError::parse("Unsupported wire type: 3")
        );
    }

    #[test]
    fn empty_data_and_missing_type_raise_argument_errors() {
        let schema = Schema::default();

        assert_eq!(
            WireFormatParser::new(&schema).parse(&[], None).unwrap_err(),
            EngineError::Argument("Binary data cannot be empty".to_string())
        );
        assert_eq!(
            WireFormatParser::new(&schema)
                .parse(&[0x00], None)
                .unwrap_err(),
            EngineError::Argument(
                "Message type required or schema must have exactly one message".to_string()
            )
        );
    }

    #[test]
    fn nested_messages_round_trip() {
        let schema = Schema {
            messages: vec![
                MessageDef {
                    name: "Outer".to_string(),
                    fields: vec![field("inner", 1, "Inner")],
                },
                MessageDef {
                    name: "Inner".to_string(),
                    fields: vec![field("id", 1, "int32")],
                },
            ],
        };

        let message = vec![Field::new(
            "inner",
            Value::Message(vec![Field::new("id", Value::Int(7))]),
        )];

        let bytes = BinarySerializer::new(&schema)
            .serialize(&message, Some("Outer"))
            .unwrap();
        let fields = WireFormatParser::new(&schema)
            .parse(&bytes, Some("Outer"))
            .unwrap();

        assert_eq!(
            fields[0].value,
            Value::Message(vec![Field::new("id", Value::Int(7))])
        );
    }

    #[test]
    fn encoding_a_non_message_as_one_raises_type_coercion() {
        let schema = Schema {
            messages: vec![MessageDef {
                name: "Outer".to_string(),
                fields: vec![field("inner", 1, "Inner")],
            }],
        };

        let message = vec![Field::new("inner", Value::Int(1))];
        let err = BinarySerializer::new(&schema)
            .serialize(&message, Some("Outer"))
            .unwrap_err();

        assert_eq!(
            err,
            EngineError::TypeCoercion("Field is not a message type".to_string())
        );
    }
}
