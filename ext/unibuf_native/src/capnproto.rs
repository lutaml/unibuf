//! Cap'n Proto binary format — a port of the reader/writer stack under
//! `lib/unibuf/parsers/capnproto/` and
//! `lib/unibuf/serializers/capnproto/`:
//!
//! | Ruby | here |
//! |---|---|
//! | `SegmentReader` | [`SegmentReader`] |
//! | `PointerDecoder` | [`PointerDecoder`] / [`Pointer`] |
//! | `StructReader` | [`StructReader`] |
//! | `ListReader` | [`ListReader`] |
//! | `SegmentBuilder` | [`SegmentBuilder`] |
//! | `PointerEncoder` | [`PointerEncoder`] |
//! | `StructWriter` | [`StructWriter`] |
//! | `ListWriter` | [`ListWriter`] |
//! | `BinaryParser` | [`BinaryParser`] |
//! | `BinarySerializer` | [`BinarySerializer`] |
//!
//! Cap'n Proto is word-aligned (8-byte) segments with 64-bit pointer
//! words. The Ruby code is the algorithmic reference and is ported
//! method-for-method, including the quirks the specs pin down: pointer
//! offsets are relative to the pointer's own position, only top-level
//! structs are resolvable (`schema.find_struct` never looks inside
//! `nested_structs`), and struct-valued list elements are not written.

use crate::error::EngineError;
use crate::value::{Enc, RbMap, Value};

/// Cap'n Proto uses 8-byte words (`WORD_SIZE`).
pub const WORD_SIZE: usize = 8;

// Pointer type constants (bits 0-1)
pub const POINTER_TYPE_STRUCT: u64 = 0;
pub const POINTER_TYPE_LIST: u64 = 1;
pub const POINTER_TYPE_FAR: u64 = 2;
pub const POINTER_TYPE_OTHER: u64 = 3;

// List element size constants (bits 32-34 for list pointers)
pub const ELEMENT_SIZE_VOID: u64 = 0;
pub const ELEMENT_SIZE_BIT: u64 = 1;
pub const ELEMENT_SIZE_BYTE: u64 = 2;
pub const ELEMENT_SIZE_TWO_BYTES: u64 = 3;
pub const ELEMENT_SIZE_FOUR_BYTES: u64 = 4;
pub const ELEMENT_SIZE_EIGHT_BYTES: u64 = 5;
pub const ELEMENT_SIZE_POINTER: u64 = 6;
pub const ELEMENT_SIZE_INLINE_COMPOSITE: u64 = 7;

/// `Models::Capnproto::FieldDefinition::PRIMITIVE_TYPES`
pub const PRIMITIVE_TYPES: &[&str] = &[
    "Void",
    "Bool",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "Float32",
    "Float64",
    "AnyPointer",
];

/// A field's type: a named type, a `List(T)` generic, or some other
/// generic the reference neither reads nor writes.
#[derive(Debug, Clone, PartialEq)]
pub enum CapType {
    Named(String),
    List(String),
    Other,
}

impl CapType {
    /// `field.primitive_type?`
    pub fn primitive(&self) -> bool {
        match self {
            CapType::Named(name) => PRIMITIVE_TYPES.contains(&name.as_str()),
            CapType::List(_) | CapType::Other => false,
        }
    }

    /// `field.list_type?`
    pub fn list(&self) -> bool {
        matches!(self, CapType::List(_))
    }

    /// `field.user_type?` — a String type that is not primitive.
    pub fn user(&self) -> bool {
        match self {
            CapType::Named(name) => !PRIMITIVE_TYPES.contains(&name.as_str()),
            CapType::List(_) | CapType::Other => false,
        }
    }

    /// The type name, for lookups and messages.
    pub fn name(&self) -> &str {
        match self {
            CapType::Named(name) => name.as_str(),
            CapType::List(_) | CapType::Other => "",
        }
    }

    /// `field.element_type`
    pub fn element_type(&self) -> Option<&str> {
        match self {
            CapType::List(element) => Some(element.as_str()),
            CapType::Named(_) | CapType::Other => None,
        }
    }
}

/// One field definition (`Models::Capnproto::FieldDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDef {
    pub name: String,
    pub ordinal: Option<i128>,
    pub type_: CapType,
    /// `field.default_value`, kept as a flattened Ruby value.
    pub default_value: Value,
}

impl FieldDef {
    /// `field.ordinal`, with the reference's `NoMethodError` when the
    /// schema carries no ordinal.
    fn ordinal(&self) -> Result<i128, EngineError> {
        self.ok_ordinal()
    }

    fn ok_ordinal(&self) -> Result<i128, EngineError> {
        self.ordinal
            .ok_or_else(|| EngineError::NoMethod("undefined method `/' for nil".to_string()))
    }
}

/// One struct definition (`Models::Capnproto::StructDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

/// One enum definition (`Models::Capnproto::EnumDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDef {
    pub name: String,
    /// `(name, ordinal)` in declaration order.
    pub values: Vec<(String, i128)>,
}

impl EnumDef {
    /// `enum_def.find_name_by_ordinal(ordinal)` — first name with it.
    pub fn find_name_by_ordinal(&self, ordinal: i128) -> Option<&str> {
        self.values
            .iter()
            .find(|(_, number)| *number == ordinal)
            .map(|(name, _)| name.as_str())
    }

    /// `enum_def.values[name]`
    pub fn find_value(&self, name: &str) -> Option<i128> {
        self.values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, ordinal)| *ordinal)
    }
}

/// A Cap'n Proto schema, flattened from `Models::Capnproto::Schema`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
}

impl Schema {
    /// `schema.find_struct(name)` — top-level structs only.
    pub fn find_struct(&self, name: &str) -> Option<&StructDef> {
        self.structs.iter().find(|s| s.name == name)
    }

    /// `schema.find_enum(name)`
    pub fn find_enum(&self, name: &str) -> Option<&EnumDef> {
        self.enums.iter().find(|e| e.name == name)
    }

    /// `schema.structs.first&.name`
    pub fn first_struct_name(&self) -> Option<&str> {
        self.structs.first().map(|s| s.name.as_str())
    }
}

// ---------------------------------------------------------------------------
// SegmentReader
// ---------------------------------------------------------------------------

/// Reader for Cap'n Proto binary segments
/// (`Parsers::Capnproto::SegmentReader`).
#[derive(Debug, Clone)]
pub struct SegmentReader<'a> {
    segments: Vec<&'a [u8]>,
    segment_count: usize,
}

impl<'a> SegmentReader<'a> {
    /// `SegmentReader.new(data)` — parses the segment table.
    pub fn new(data: &'a [u8]) -> Result<Self, EngineError> {
        // `return if @data.nil? || @data.empty?`
        if data.is_empty() {
            return Ok(SegmentReader {
                segments: Vec::new(),
                segment_count: 0,
            });
        }

        // Read segment count: (N + 1) where N is in the first 4 bytes.
        // A header shorter than 4 bytes leaves the reference comparing
        // `nil`, which is the `NoMethodError` mirrored here.
        let Some(header) = data.get(0..4) else {
            return Err(EngineError::NoMethod(
                "undefined method `+' for nil".to_string(),
            ));
        };
        let segment_count_minus_one =
            u32::from_le_bytes(<[u8; 4]>::try_from(header).expect("a 4-byte header"));
        let segment_count = segment_count_minus_one as usize + 1;

        // Read segment sizes (each a 4-byte little-endian integer),
        // starting at byte 4.
        let mut offset = 4usize;
        let mut segment_sizes = Vec::new();

        for _ in 0..segment_count {
            let Some(raw) = data.get(offset..offset + 4) else {
                return Err(EngineError::NoMethod(
                    "undefined method `*' for nil".to_string(),
                ));
            };
            segment_sizes.push(u32::from_le_bytes(
                <[u8; 4]>::try_from(raw).expect("4-byte segment size"),
            ));
            offset += 4;
        }

        // Align to 8 bytes: an even segment count needs 4 bytes padding.
        if segment_count % 2 == 0 {
            offset += 4;
        }

        // Read each segment (a short buffer leaves a short segment, so
        // the per-read bounds checks below fire exactly as Ruby's do).
        let mut segments = Vec::new();
        for size_in_words in segment_sizes {
            let size_in_bytes = size_in_words as usize * WORD_SIZE;
            let end = (offset + size_in_bytes).min(data.len());
            let start = offset.min(data.len());
            segments.push(&data[start..end]);
            offset += size_in_bytes;
        }

        Ok(SegmentReader {
            segments,
            segment_count,
        })
    }

    /// `#read_word(segment_id, word_offset)` — a 64-bit word.
    pub fn read_word(&self, segment_id: i64, word_offset: i64) -> Result<u64, EngineError> {
        if segment_id < 0 || segment_id as usize >= self.segment_count {
            return Err(EngineError::Argument("Invalid segment ID".to_string()));
        }
        if word_offset < 0 {
            return Err(EngineError::Argument("Invalid word offset".to_string()));
        }

        let segment = self.segments[segment_id as usize];
        let byte_offset = word_offset as usize * WORD_SIZE;

        if byte_offset + WORD_SIZE > segment.len() {
            return Err(EngineError::Argument("Offset out of bounds".to_string()));
        }

        // Read 8 bytes as a little-endian 64-bit unsigned integer
        let bytes = &segment[byte_offset..byte_offset + WORD_SIZE];
        Ok(u64::from_le_bytes(
            <[u8; 8]>::try_from(bytes).expect("8 bytes"),
        ))
    }

    /// `#read_bytes(segment_id, byte_offset, length)`
    pub fn read_bytes(
        &self,
        segment_id: i64,
        byte_offset: i64,
        length: i64,
    ) -> Result<&'a [u8], EngineError> {
        if segment_id < 0 || segment_id as usize >= self.segment_count {
            return Err(EngineError::Argument("Invalid segment ID".to_string()));
        }

        let segment = self.segments[segment_id as usize];
        if byte_offset < 0
            || length < 0
            || (byte_offset as usize) + (length as usize) > segment.len()
        {
            return Err(EngineError::Argument("Offset out of bounds".to_string()));
        }

        Ok(&segment[byte_offset as usize..(byte_offset + length) as usize])
    }

    /// `#segment_size(segment_id)` — size in words.
    pub fn segment_size(&self, segment_id: i64) -> Result<usize, EngineError> {
        if segment_id < 0 || segment_id as usize >= self.segment_count {
            return Err(EngineError::Argument("Invalid segment ID".to_string()));
        }

        Ok(self.segments[segment_id as usize].len() / WORD_SIZE)
    }

    /// `#segment_exists?(segment_id)`
    pub fn segment_exists(&self, segment_id: i64) -> bool {
        segment_id >= 0 && (segment_id as usize) < self.segment_count
    }

    /// `#segment_count`
    pub fn segment_count(&self) -> usize {
        self.segment_count
    }
}

// ---------------------------------------------------------------------------
// PointerDecoder / PointerEncoder
// ---------------------------------------------------------------------------

/// A decoded pointer word (`PointerDecoder.decode`'s Hash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Null,
    Struct {
        offset: i64,
        data_words: u16,
        pointer_words: u16,
    },
    List {
        offset: i64,
        element_size: u64,
        element_count: u64,
    },
    Far {
        offset: u64,
        segment_id: u32,
        double_far: bool,
    },
    Capability {
        index: u32,
    },
}

impl Pointer {
    /// The `:type` symbol of the reference's Hash.
    pub fn type_name(&self) -> &'static str {
        match self {
            Pointer::Null => "null",
            Pointer::Struct { .. } => "struct",
            Pointer::List { .. } => "list",
            Pointer::Far { .. } => "far",
            Pointer::Capability { .. } => "capability",
        }
    }

    /// `element_size_name` for a list pointer.
    pub fn element_size_name(&self) -> &'static str {
        match self {
            Pointer::List { element_size, .. } => match *element_size {
                ELEMENT_SIZE_VOID => "void",
                ELEMENT_SIZE_BIT => "bit",
                ELEMENT_SIZE_BYTE => "byte",
                ELEMENT_SIZE_TWO_BYTES => "two_bytes",
                ELEMENT_SIZE_FOUR_BYTES => "four_bytes",
                ELEMENT_SIZE_EIGHT_BYTES => "eight_bytes",
                ELEMENT_SIZE_POINTER => "pointer",
                ELEMENT_SIZE_INLINE_COMPOSITE => "inline_composite",
                _ => "unknown",
            },
            _ => "unknown",
        }
    }
}

/// Decoder for Cap'n Proto pointer words (`PointerDecoder`).
#[derive(Debug, Clone, Copy)]
pub struct PointerDecoder;

impl PointerDecoder {
    /// `PointerDecoder.decode(word)`
    pub fn decode(word: u64) -> Pointer {
        if word == 0 {
            return Pointer::Null;
        }

        match word & 0x3 {
            POINTER_TYPE_STRUCT => Self::decode_struct_pointer(word),
            POINTER_TYPE_LIST => Self::decode_list_pointer(word),
            POINTER_TYPE_FAR => Self::decode_far_pointer(word),
            _ => Self::decode_other_pointer(word),
        }
    }

    /// `PointerDecoder.null_pointer?(word)`
    pub fn null_pointer(word: u64) -> bool {
        word == 0
    }

    /// Bits: 0-1 type, 2-31 signed offset (30 bits), 32-47 data words,
    /// 48-63 pointer words.
    fn decode_struct_pointer(word: u64) -> Pointer {
        // Extract offset (bits 2-31, signed)
        let offset_raw = (word >> 2) & 0x3FFFFFFF;
        // Convert to a signed 30-bit integer
        let offset = if offset_raw >= 0x20000000 {
            offset_raw as i64 - 0x40000000
        } else {
            offset_raw as i64
        };

        // Extract data section size (bits 32-47)
        let data_size = (word >> 32) & 0xFFFF;

        // Extract pointer section size (bits 48-63)
        let pointer_size = (word >> 48) & 0xFFFF;

        Pointer::Struct {
            offset,
            data_words: data_size as u16,
            pointer_words: pointer_size as u16,
        }
    }

    /// Bits: 0-1 type, 2-31 signed offset (30 bits), 32-34 element size,
    /// 35-63 element count.
    fn decode_list_pointer(word: u64) -> Pointer {
        let offset_raw = (word >> 2) & 0x3FFFFFFF;
        let offset = if offset_raw >= 0x20000000 {
            offset_raw as i64 - 0x40000000
        } else {
            offset_raw as i64
        };

        let element_size = (word >> 32) & 0x7;
        let element_count = (word >> 35) & 0x1FFFFFFF;

        Pointer::List {
            offset,
            element_size,
            element_count,
        }
    }

    /// Bits: 0-1 type, 2 landing-pad flag, 3-31 offset (29 bits),
    /// 32-63 segment id.
    fn decode_far_pointer(word: u64) -> Pointer {
        let double_far = (word >> 2) & 0x1 == 1;
        let offset = (word >> 3) & 0x1FFFFFFF;
        let segment_id = (word >> 32) & 0xFFFF_FFFF;

        Pointer::Far {
            offset,
            segment_id: segment_id as u32,
            double_far,
        }
    }

    /// A capability pointer: `index` in bits 32-63.
    fn decode_other_pointer(word: u64) -> Pointer {
        Pointer::Capability {
            index: ((word >> 32) & 0xFFFF_FFFF) as u32,
        }
    }
}

/// Encoder for Cap'n Proto pointer words (`PointerEncoder`).
#[derive(Debug, Clone, Copy)]
pub struct PointerEncoder;

impl PointerEncoder {
    /// `PointerEncoder.encode_null`
    pub fn encode_null() -> u64 {
        0
    }

    /// `PointerEncoder.encode_struct(offset, data_words, pointer_words)`
    pub fn encode_struct(offset: i64, data_words: u64, pointer_words: u64) -> u64 {
        // Bits: [pointer_words:16][data_words:16][offset:30][type:2]
        let offset_bits = offset as i128 & 0x3FFFFFFF;

        let word = i128::from(POINTER_TYPE_STRUCT)
            | (offset_bits << 2)
            | ((data_words as i128) << 32)
            | ((pointer_words as i128) << 48);

        (word & 0xFFFF_FFFF_FFFF_FFFF) as u64
    }

    /// `PointerEncoder.encode_list(offset, element_size, element_count)`
    pub fn encode_list(offset: i64, element_size: u64, element_count: u64) -> u64 {
        // Bits: [element_count:29][element_size:3][offset:30][type:2]
        let offset_bits = offset as i128 & 0x3FFFFFFF;

        let word = i128::from(POINTER_TYPE_LIST)
            | (offset_bits << 2)
            | ((element_size as i128) << 32)
            | ((element_count as i128) << 35);

        (word & 0xFFFF_FFFF_FFFF_FFFF) as u64
    }

    /// `PointerEncoder.encode_far(segment_id, offset, double_far: false)`
    pub fn encode_far(segment_id: u64, offset: u64, double_far: bool) -> u64 {
        // Bits: [segment_id:32][offset:29][double_far:1][type:2]
        let double_far_bit = i128::from(double_far);

        let word = i128::from(POINTER_TYPE_FAR)
            | (double_far_bit << 2)
            | ((offset as i128) << 3)
            | ((segment_id as i128) << 32);

        (word & 0xFFFF_FFFF_FFFF_FFFF) as u64
    }

    /// `PointerEncoder.encode_capability(index)`
    pub fn encode_capability(index: u64) -> u64 {
        // Bits: [index:32][reserved:30][type:2]
        let word = i128::from(POINTER_TYPE_OTHER) | ((index as i128) << 32);

        (word & 0xFFFF_FFFF_FFFF_FFFF) as u64
    }

    /// `PointerEncoder.element_size_for_type(type_name)`
    pub fn element_size_for_type(type_name: &str) -> u64 {
        match type_name {
            "Void" => ELEMENT_SIZE_VOID,
            "Bool" => ELEMENT_SIZE_BIT,
            "Int8" | "UInt8" => ELEMENT_SIZE_BYTE,
            "Int16" | "UInt16" => ELEMENT_SIZE_TWO_BYTES,
            "Int32" | "UInt32" | "Float32" => ELEMENT_SIZE_FOUR_BYTES,
            "Int64" | "UInt64" | "Float64" => ELEMENT_SIZE_EIGHT_BYTES,
            // For user types and Text/Data
            _ => ELEMENT_SIZE_POINTER,
        }
    }
}

// ---------------------------------------------------------------------------
// StructReader / StructWriter
// ---------------------------------------------------------------------------

/// The location a pointer resolved to (`StructReader#follow_pointer`'s Hash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Struct {
        segment_id: i64,
        word_offset: i64,
        data_words: i64,
        pointer_words: i64,
    },
    List {
        segment_id: i64,
        word_offset: i64,
        element_size: u64,
        element_count: u64,
    },
    Far {
        segment_id: i64,
        word_offset: i64,
    },
}

/// Reader for Cap'n Proto struct data (`Parsers::Capnproto::StructReader`).
#[derive(Debug, Clone, Copy)]
pub struct StructReader {
    segment_id: i64,
    word_offset: i64,
    data_words: i64,
    pointer_words: i64,
}

impl StructReader {
    /// `StructReader.new(segment_reader, segment_id, word_offset,
    /// data_words, pointer_words)` — the segment reader is passed to
    /// each read instead of being held, so the struct stays `Copy`.
    pub fn new(segment_id: i64, word_offset: i64, data_words: i64, pointer_words: i64) -> Self {
        StructReader {
            segment_id,
            word_offset,
            data_words,
            pointer_words,
        }
    }

    /// `#read_data_field(word_index, bit_offset, bit_width)`
    pub fn read_data_field(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        bit_offset: u32,
        bit_width: u32,
    ) -> Result<u64, EngineError> {
        let word_index = word_index as i64;
        if word_index >= self.data_words {
            return Ok(0);
        }

        let word = segments.read_word(self.segment_id, self.word_offset + word_index)?;

        // Extract bits
        let mask = if bit_width >= 64 {
            u64::MAX
        } else {
            (1u64 << bit_width) - 1
        };
        Ok((word >> bit_offset) & mask)
    }

    /// `#read_int8(word_index, byte_offset)`
    pub fn read_int8(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        byte_offset: i128,
    ) -> Result<i128, EngineError> {
        let value = self.read_data_field(segments, word_index, byte_offset as u32 * 8, 8)?;
        // Convert to signed
        Ok(if value >= 128 {
            i128::from(value) - 256
        } else {
            i128::from(value)
        })
    }

    /// `#read_uint8(word_index, byte_offset)`
    pub fn read_uint8(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        byte_offset: i128,
    ) -> Result<i128, EngineError> {
        Ok(i128::from(self.read_data_field(
            segments,
            word_index,
            byte_offset as u32 * 8,
            8,
        )?))
    }

    /// `#read_int16(word_index, half_word_offset)`
    pub fn read_int16(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        half_word_offset: i128,
    ) -> Result<i128, EngineError> {
        let value = self.read_data_field(segments, word_index, half_word_offset as u32 * 16, 16)?;
        Ok(if value >= 32768 {
            i128::from(value) - 65536
        } else {
            i128::from(value)
        })
    }

    /// `#read_uint16(word_index, half_word_offset)`
    pub fn read_uint16(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        half_word_offset: i128,
    ) -> Result<i128, EngineError> {
        Ok(i128::from(self.read_data_field(
            segments,
            word_index,
            half_word_offset as u32 * 16,
            16,
        )?))
    }

    /// `#read_int32(word_index, dword_offset)`
    pub fn read_int32(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        dword_offset: i128,
    ) -> Result<i128, EngineError> {
        let value = self.read_data_field(segments, word_index, dword_offset as u32 * 32, 32)?;
        Ok(if value >= 2147483648 {
            i128::from(value) - 4294967296
        } else {
            i128::from(value)
        })
    }

    /// `#read_uint32(word_index, dword_offset)`
    pub fn read_uint32(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        dword_offset: i128,
    ) -> Result<i128, EngineError> {
        Ok(i128::from(self.read_data_field(
            segments,
            word_index,
            dword_offset as u32 * 32,
            32,
        )?))
    }

    /// `#read_int64(word_index)`
    pub fn read_int64(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
    ) -> Result<i128, EngineError> {
        let value = self.read_data_field(segments, word_index, 0, 64)?;
        Ok(if value >= 9223372036854775808 {
            i128::from(value) - 18446744073709551616
        } else {
            i128::from(value)
        })
    }

    /// `#read_uint64(word_index)`
    pub fn read_uint64(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
    ) -> Result<i128, EngineError> {
        Ok(i128::from(
            self.read_data_field(segments, word_index, 0, 64)?,
        ))
    }

    /// `#read_float32(word_index, dword_offset)`
    pub fn read_float32(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        dword_offset: i128,
    ) -> Result<f64, EngineError> {
        let bits = self.read_uint32(segments, word_index, dword_offset)?;
        Ok(f64::from(f32::from_bits(bits as u32)))
    }

    /// `#read_float64(word_index)`
    pub fn read_float64(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
    ) -> Result<f64, EngineError> {
        let bits = self.read_uint64(segments, word_index)?;
        Ok(f64::from_bits(bits as u64))
    }

    /// `#read_bool(word_index, bit_offset)`
    pub fn read_bool(
        &self,
        segments: &SegmentReader<'_>,
        word_index: i128,
        bit_offset: i128,
    ) -> Result<bool, EngineError> {
        Ok(self.read_data_field(segments, word_index, bit_offset as u32, 1)? == 1)
    }

    /// `#read_pointer(pointer_index)`
    pub fn read_pointer(
        &self,
        segments: &SegmentReader<'_>,
        pointer_index: i128,
    ) -> Result<Option<Pointer>, EngineError> {
        let pointer_index = pointer_index as i64;
        if pointer_index >= self.pointer_words {
            return Ok(None);
        }

        let pointer_word_offset = self.word_offset + self.data_words + pointer_index;
        let pointer_word = segments.read_word(self.segment_id, pointer_word_offset)?;

        if pointer_word == 0 {
            return Ok(None);
        }

        Ok(Some(PointerDecoder::decode(pointer_word)))
    }

    /// `#follow_pointer(pointer_index)`
    pub fn follow_pointer(
        &self,
        segments: &SegmentReader<'_>,
        pointer_index: i128,
    ) -> Result<Option<Target>, EngineError> {
        // Narrowed for the position arithmetic below.
        let index = pointer_index as i64;
        let Some(pointer) = self.read_pointer(segments, pointer_index)? else {
            return Ok(None);
        };

        Ok(match pointer {
            // Struct pointer: relative to its own position
            Pointer::Struct {
                offset,
                data_words,
                pointer_words,
            } => {
                let pointer_position = self.word_offset + self.data_words + index;
                let target_offset = pointer_position + 1 + offset;
                Some(Target::Struct {
                    segment_id: self.segment_id,
                    word_offset: target_offset,
                    data_words: i64::from(data_words),
                    pointer_words: i64::from(pointer_words),
                })
            }
            // List pointer: relative to its own position
            Pointer::List {
                offset,
                element_size,
                element_count,
            } => {
                let pointer_position = self.word_offset + self.data_words + index;
                let target_offset = pointer_position + 1 + offset;
                Some(Target::List {
                    segment_id: self.segment_id,
                    word_offset: target_offset,
                    element_size,
                    element_count,
                })
            }
            // Far pointer: another segment
            Pointer::Far {
                offset, segment_id, ..
            } => Some(Target::Far {
                segment_id: i64::from(segment_id),
                word_offset: offset as i64,
            }),
            Pointer::Null | Pointer::Capability { .. } => None,
        })
    }
}

/// Writer for Cap'n Proto struct data
/// (`Serializers::Capnproto::StructWriter`).
#[derive(Debug, Clone, Copy)]
pub struct StructWriter {
    segment_id: i64,
    word_offset: i64,
    data_words: i64,
    pointer_words: i64,
}

impl StructWriter {
    /// `StructWriter.new(segment_builder, segment_id, word_offset,
    /// data_words, pointer_words)`
    pub fn new(segment_id: i64, word_offset: i64, data_words: i64, pointer_words: i64) -> Self {
        StructWriter {
            segment_id,
            word_offset,
            data_words,
            pointer_words,
        }
    }

    /// `#write_data_field(word_index, bit_offset, bit_width, value)`
    pub fn write_data_field(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        bit_offset: u32,
        bit_width: u32,
        value: u64,
    ) -> Result<(), EngineError> {
        let word_index = word_index as i64;
        if word_index >= self.data_words {
            return Ok(());
        }

        // Read the current word
        let current = builder
            .segments()
            .get(self.segment_id as usize)
            .and_then(|segment| segment.get((self.word_offset + word_index) as usize))
            .copied()
            .unwrap_or(0);

        // Create the mask and insert the value
        let mask = if bit_width >= 64 {
            u64::MAX
        } else {
            ((1u64 << bit_width) - 1) << bit_offset
        };
        let cleared = current & !mask;
        let new_value = cleared | ((value << bit_offset) & mask);

        builder.write_word(
            self.segment_id,
            self.word_offset + word_index,
            new_value as i128,
        )
    }

    /// `#write_uint8(word_index, byte_offset, value)`
    pub fn write_uint8(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        byte_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        self.write_data_field(
            builder,
            word_index,
            byte_offset as u32 * 8,
            8,
            value as u64 & 0xFF,
        )
    }

    /// `#write_int8(word_index, byte_offset, value)`
    pub fn write_int8(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        byte_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        let unsigned = if value < 0 { value + 256 } else { value };
        self.write_uint8(builder, word_index, byte_offset, unsigned)
    }

    /// `#write_uint16(word_index, half_word_offset, value)`
    pub fn write_uint16(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        half_word_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        self.write_data_field(
            builder,
            word_index,
            half_word_offset as u32 * 16,
            16,
            value as u64 & 0xFFFF,
        )
    }

    /// `#write_int16(word_index, half_word_offset, value)`
    pub fn write_int16(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        half_word_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        let unsigned = if value < 0 { value + 65536 } else { value };
        self.write_uint16(builder, word_index, half_word_offset, unsigned)
    }

    /// `#write_uint32(word_index, dword_offset, value)`
    pub fn write_uint32(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        dword_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        self.write_data_field(
            builder,
            word_index,
            dword_offset as u32 * 32,
            32,
            value as u64 & 0xFFFF_FFFF,
        )
    }

    /// `#write_int32(word_index, dword_offset, value)`
    pub fn write_int32(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        dword_offset: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        let unsigned = if value < 0 { value + 4294967296 } else { value };
        self.write_uint32(builder, word_index, dword_offset, unsigned)
    }

    /// `#write_uint64(word_index, value)`
    pub fn write_uint64(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        let word_index = word_index as i64;
        builder.write_word(
            self.segment_id,
            self.word_offset + word_index,
            value & 0xFFFF_FFFF_FFFF_FFFF,
        )
    }

    /// `#write_int64(word_index, value)`
    pub fn write_int64(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        value: i128,
    ) -> Result<(), EngineError> {
        let unsigned = if value < 0 {
            value + 18446744073709551616
        } else {
            value
        };
        self.write_uint64(builder, word_index, unsigned)
    }

    /// `#write_float32(word_index, dword_offset, value)`
    pub fn write_float32(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        dword_offset: i128,
        value: f64,
    ) -> Result<(), EngineError> {
        let bits = (value as f32).to_bits();
        self.write_uint32(builder, word_index, dword_offset, i128::from(bits))
    }

    /// `#write_float64(word_index, value)`
    pub fn write_float64(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        value: f64,
    ) -> Result<(), EngineError> {
        let bits = value.to_bits();
        self.write_uint64(builder, word_index, i128::from(bits))
    }

    /// `#write_bool(word_index, bit_offset, value)`
    pub fn write_bool(
        &self,
        builder: &mut SegmentBuilder,
        word_index: i128,
        bit_offset: i128,
        value: &Value,
    ) -> Result<(), EngineError> {
        self.write_data_field(
            builder,
            word_index,
            bit_offset as u32,
            1,
            u64::from(value.truthy()),
        )
    }

    /// `#write_pointer(pointer_index, pointer_word)`
    pub fn write_pointer(
        &self,
        builder: &mut SegmentBuilder,
        pointer_index: i128,
        pointer_word: u64,
    ) -> Result<(), EngineError> {
        let pointer_index = pointer_index as i64;
        if pointer_index >= self.pointer_words {
            return Ok(());
        }

        let pointer_word_offset = self.word_offset + self.data_words + pointer_index;
        builder.write_word(
            self.segment_id,
            pointer_word_offset,
            i128::from(pointer_word),
        )
    }

    /// `#pointer_position(pointer_index)`
    pub fn pointer_position(&self, pointer_index: i128) -> i64 {
        self.word_offset + self.data_words + pointer_index as i64
    }
}

// ---------------------------------------------------------------------------
// ListReader / ListWriter
// ---------------------------------------------------------------------------

/// The primitive element types `ListReader#read_primitive` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    Void,
    Bit,
    Int8,
    UInt8,
    Int16,
    UInt16,
    Int32,
    UInt32,
    Int64,
    UInt64,
    Float32,
    Float64,
    Bool,
}

/// `#type_to_symbol` — the reference's fallback is `:uint64`.
pub fn type_to_symbol(type_name: &str) -> Primitive {
    match type_name {
        "Int8" => Primitive::Int8,
        "UInt8" => Primitive::UInt8,
        "Int16" => Primitive::Int16,
        "UInt16" => Primitive::UInt16,
        "Int32" => Primitive::Int32,
        "UInt32" => Primitive::UInt32,
        "Int64" => Primitive::Int64,
        "UInt64" => Primitive::UInt64,
        "Float32" => Primitive::Float32,
        "Float64" => Primitive::Float64,
        "Bool" => Primitive::Bool,
        _ => Primitive::UInt64,
    }
}

/// Reader for Cap'n Proto list data (`Parsers::Capnproto::ListReader`).
#[derive(Debug, Clone, Copy)]
pub struct ListReader {
    segment_id: i64,
    word_offset: i64,
    element_size: u64,
    element_count: u64,
}

impl ListReader {
    /// `ListReader.new(segment_reader, segment_id, word_offset,
    /// element_size, element_count)`
    pub fn new(segment_id: i64, word_offset: i64, element_size: u64, element_count: u64) -> Self {
        ListReader {
            segment_id,
            word_offset,
            element_size,
            element_count,
        }
    }

    /// `#length`
    pub fn length(&self) -> u64 {
        self.element_count
    }

    /// `#read_primitive(index, type)`
    pub fn read_primitive(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
        type_: Primitive,
    ) -> Result<Value, EngineError> {
        if index >= self.element_count {
            return Err(EngineError::Argument("Index out of bounds".to_string()));
        }

        Ok(match self.element_size {
            ELEMENT_SIZE_VOID => Value::Nil,
            ELEMENT_SIZE_BIT => Value::Bool(self.read_bit(segments, index)?),
            ELEMENT_SIZE_BYTE => self.read_byte(segments, index, type_)?,
            ELEMENT_SIZE_TWO_BYTES => self.read_two_bytes(segments, index, type_)?,
            ELEMENT_SIZE_FOUR_BYTES => self.read_four_bytes(segments, index, type_)?,
            ELEMENT_SIZE_EIGHT_BYTES => self.read_eight_bytes(segments, index, type_)?,
            _ => Err(EngineError::Runtime(
                "Cannot read primitive from this list type".to_string(),
            ))?,
        })
    }

    /// `#read_pointer(index)`
    pub fn read_pointer(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
    ) -> Result<Option<Pointer>, EngineError> {
        if index >= self.element_count {
            return Err(EngineError::Argument("Index out of bounds".to_string()));
        }
        if self.element_size != ELEMENT_SIZE_POINTER {
            return Err(EngineError::Runtime(
                "List elements are not pointers".to_string(),
            ));
        }

        let pointer_word = segments.read_word(self.segment_id, self.word_offset + index as i64)?;

        if pointer_word == 0 {
            return Ok(None);
        }

        Ok(Some(PointerDecoder::decode(pointer_word)))
    }

    /// `#read_struct(index)`
    pub fn read_struct(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
    ) -> Result<StructReader, EngineError> {
        if index >= self.element_count {
            return Err(EngineError::Argument("Index out of bounds".to_string()));
        }

        if self.element_size == ELEMENT_SIZE_INLINE_COMPOSITE {
            self.read_inline_composite_struct(segments, index)
        } else {
            Err(EngineError::Runtime(
                "List elements are not structs".to_string(),
            ))
        }
    }

    /// `#read_text` — a byte list with a null terminator.
    pub fn read_text(&self, segments: &SegmentReader<'_>) -> Result<Value, EngineError> {
        if self.element_size != ELEMENT_SIZE_BYTE {
            return Err(EngineError::Runtime("Not a text list".to_string()));
        }

        // Text is a byte list with a null terminator
        let mut bytes = Vec::with_capacity(self.element_count as usize);
        for i in 0..self.element_count {
            bytes.push(self.read_byte_u8(segments, i)?);
        }
        // Remove the null terminator
        if bytes.last() == Some(&0) {
            bytes.pop();
        }

        Ok(Value::Str(bytes, Enc::Utf8))
    }

    /// `#read_data` — a binary blob.
    pub fn read_data(&self, segments: &SegmentReader<'_>) -> Result<Value, EngineError> {
        if self.element_size != ELEMENT_SIZE_BYTE {
            return Err(EngineError::Runtime("Not a data list".to_string()));
        }

        let mut bytes = Vec::with_capacity(self.element_count as usize);
        for i in 0..self.element_count {
            bytes.push(self.read_byte_u8(segments, i)?);
        }

        Ok(Value::Str(bytes, Enc::Binary))
    }

    /// `#read_bit`
    fn read_bit(&self, segments: &SegmentReader<'_>, index: u64) -> Result<bool, EngineError> {
        let word_index = index / 64;
        let bit_index = index % 64;
        let word = segments.read_word(self.segment_id, self.word_offset + word_index as i64)?;

        Ok((word >> bit_index) & 1 == 1)
    }

    fn read_byte_u8(&self, segments: &SegmentReader<'_>, index: u64) -> Result<u8, EngineError> {
        let word_index = index / 8;
        let byte_index = index % 8;
        let word = segments.read_word(self.segment_id, self.word_offset + word_index as i64)?;

        Ok(((word >> (byte_index * 8)) & 0xFF) as u8)
    }

    /// `#read_byte`
    fn read_byte(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
        type_: Primitive,
    ) -> Result<Value, EngineError> {
        let value = i128::from(self.read_byte_u8(segments, index)?);

        // Convert to signed if needed
        Ok(Value::Int(match type_ {
            Primitive::Int8 if value >= 128 => value - 256,
            _ => value,
        }))
    }

    /// `#read_two_bytes`
    fn read_two_bytes(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
        type_: Primitive,
    ) -> Result<Value, EngineError> {
        let word_index = index / 4;
        let half_word_index = index % 4;
        let word = segments.read_word(self.segment_id, self.word_offset + word_index as i64)?;

        let value = i128::from((word >> (half_word_index * 16)) & 0xFFFF);

        // Convert to signed if needed
        Ok(Value::Int(match type_ {
            Primitive::Int16 if value >= 32768 => value - 65536,
            _ => value,
        }))
    }

    /// `#read_four_bytes`
    fn read_four_bytes(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
        type_: Primitive,
    ) -> Result<Value, EngineError> {
        let word_index = index / 2;
        let dword_index = index % 2;
        let word = segments.read_word(self.segment_id, self.word_offset + word_index as i64)?;

        let value = i128::from((word >> (dword_index * 32)) & 0xFFFF_FFFF);

        Ok(match type_ {
            Primitive::Int32 if value >= 2147483648 => Value::Int(value - 4294967296),
            Primitive::Int32 => Value::Int(value),
            Primitive::Float32 => Value::Float(f64::from(f32::from_bits(value as u32))),
            _ => Value::Int(value),
        })
    }

    /// `#read_eight_bytes`
    fn read_eight_bytes(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
        type_: Primitive,
    ) -> Result<Value, EngineError> {
        let word = segments.read_word(self.segment_id, self.word_offset + index as i64)?;
        let value = i128::from(word);

        Ok(match type_ {
            Primitive::Int64 if value >= 9223372036854775808 => {
                Value::Int(value - 18446744073709551616)
            }
            Primitive::Int64 => Value::Int(value),
            Primitive::Float64 => Value::Float(f64::from_bits(word)),
            _ => Value::Int(value),
        })
    }

    /// `#read_inline_composite_struct`
    fn read_inline_composite_struct(
        &self,
        segments: &SegmentReader<'_>,
        index: u64,
    ) -> Result<StructReader, EngineError> {
        // For inline composite, the first word is a tag describing the size
        let tag_word = segments.read_word(self.segment_id, self.word_offset)?;
        let Pointer::Struct {
            data_words,
            pointer_words,
            ..
        } = PointerDecoder::decode(tag_word)
        else {
            return Err(EngineError::Runtime(
                "Invalid inline composite tag".to_string(),
            ));
        };

        let struct_size = i64::from(data_words) + i64::from(pointer_words);

        // Structs start after the tag
        let struct_offset = self.word_offset + 1 + (index as i64 * struct_size);

        Ok(StructReader::new(
            self.segment_id,
            struct_offset,
            i64::from(data_words),
            i64::from(pointer_words),
        ))
    }
}

/// Writer for Cap'n Proto list data
/// (`Serializers::Capnproto::ListWriter`).
#[derive(Debug, Clone, Copy)]
pub struct ListWriter {
    segment_id: i64,
    word_offset: i64,
    element_size: u64,
    element_count: u64,
}

impl ListWriter {
    /// `ListWriter.new(segment_builder, segment_id, word_offset,
    /// element_size, element_count)`
    pub fn new(segment_id: i64, word_offset: i64, element_size: u64, element_count: u64) -> Self {
        ListWriter {
            segment_id,
            word_offset,
            element_size,
            element_count,
        }
    }

    /// `#write_primitive(index, value, type)`
    pub fn write_primitive(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
        type_: Primitive,
    ) -> Result<(), EngineError> {
        if index >= self.element_count {
            return Err(EngineError::Argument("Index out of bounds".to_string()));
        }

        match self.element_size {
            ELEMENT_SIZE_VOID => Ok(()), // Void - nothing to write
            ELEMENT_SIZE_BIT => self.write_bit(builder, index, value),
            ELEMENT_SIZE_BYTE => self.write_byte(builder, index, value, type_),
            ELEMENT_SIZE_TWO_BYTES => self.write_two_bytes(builder, index, value, type_),
            ELEMENT_SIZE_FOUR_BYTES => self.write_four_bytes(builder, index, value, type_),
            ELEMENT_SIZE_EIGHT_BYTES => self.write_eight_bytes(builder, index, value, type_),
            _ => Err(EngineError::Runtime(
                "Cannot write primitive to this list type".to_string(),
            )),
        }
    }

    /// `#write_pointer(index, pointer_word)`
    pub fn write_pointer(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        pointer_word: u64,
    ) -> Result<(), EngineError> {
        if index >= self.element_count {
            return Err(EngineError::Argument("Index out of bounds".to_string()));
        }
        if self.element_size != ELEMENT_SIZE_POINTER {
            return Err(EngineError::Runtime(
                "List elements are not pointers".to_string(),
            ));
        }

        builder.write_word(
            self.segment_id,
            self.word_offset + index as i64,
            i128::from(pointer_word),
        )
    }

    /// `#write_text(text)` — a byte list with a null terminator.
    pub fn write_text(
        &self,
        builder: &mut SegmentBuilder,
        text: &Value,
    ) -> Result<(), EngineError> {
        if self.element_size != ELEMENT_SIZE_BYTE {
            return Err(EngineError::Runtime("Not a byte list".to_string()));
        }

        let mut bytes = text.as_bytes("bytes")?.to_vec();
        bytes.push(0); // Add the null terminator

        for (i, byte) in bytes.iter().enumerate() {
            if (i as u64) < self.element_count {
                self.write_byte(
                    builder,
                    i as u64,
                    &Value::Int(i128::from(*byte)),
                    Primitive::UInt8,
                )?;
            }
        }

        Ok(())
    }

    /// `#write_data(data)` — binary as a byte list.
    pub fn write_data(
        &self,
        builder: &mut SegmentBuilder,
        data: &Value,
    ) -> Result<(), EngineError> {
        if self.element_size != ELEMENT_SIZE_BYTE {
            return Err(EngineError::Runtime("Not a byte list".to_string()));
        }

        for (i, byte) in data.as_bytes("bytes")?.iter().enumerate() {
            if (i as u64) < self.element_count {
                self.write_byte(
                    builder,
                    i as u64,
                    &Value::Int(i128::from(*byte)),
                    Primitive::UInt8,
                )?;
            }
        }

        Ok(())
    }

    /// The current word, or 0 when it is out of range.
    fn current_word(builder: &SegmentBuilder, segment_id: i64, word_offset: i64) -> u64 {
        builder
            .segments()
            .get(segment_id as usize)
            .and_then(|segment| segment.get(word_offset as usize))
            .copied()
            .unwrap_or(0)
    }

    /// `#write_bit`
    fn write_bit(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
    ) -> Result<(), EngineError> {
        let word_index = index / 64;
        let bit_index = index % 64;
        let current = Self::current_word(
            builder,
            self.segment_id,
            self.word_offset + word_index as i64,
        );

        let new_value = if value.truthy() {
            current | (1 << bit_index)
        } else {
            current & !(1 << bit_index)
        };

        builder.write_word(
            self.segment_id,
            self.word_offset + word_index as i64,
            i128::from(new_value),
        )
    }

    /// `#write_byte`
    fn write_byte(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
        type_: Primitive,
    ) -> Result<(), EngineError> {
        let word_index = index / 8;
        let byte_index = index % 8;
        let current = Self::current_word(
            builder,
            self.segment_id,
            self.word_offset + word_index as i64,
        );

        // Clear the byte
        let mask = 0xFFu64 << (byte_index * 8);
        let cleared = current & !mask;

        // Set the new value
        let raw = value.as_int("negative?")?;
        let byte_value = if type_ == Primitive::Int8 && raw < 0 {
            raw + 256
        } else {
            raw
        };
        let new_value = cleared | (((byte_value as u64) & 0xFF) << (byte_index * 8));

        builder.write_word(
            self.segment_id,
            self.word_offset + word_index as i64,
            i128::from(new_value),
        )
    }

    /// `#write_two_bytes`
    fn write_two_bytes(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
        type_: Primitive,
    ) -> Result<(), EngineError> {
        let word_index = index / 4;
        let half_word_index = index % 4;
        let current = Self::current_word(
            builder,
            self.segment_id,
            self.word_offset + word_index as i64,
        );

        // Clear the half-word
        let mask = 0xFFFFu64 << (half_word_index * 16);
        let cleared = current & !mask;

        let raw = value.as_int("negative?")?;
        let short_value = if type_ == Primitive::Int16 && raw < 0 {
            raw + 65536
        } else {
            raw
        };
        let new_value = cleared | (((short_value as u64) & 0xFFFF) << (half_word_index * 16));

        builder.write_word(
            self.segment_id,
            self.word_offset + word_index as i64,
            i128::from(new_value),
        )
    }

    /// `#write_four_bytes`
    fn write_four_bytes(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
        type_: Primitive,
    ) -> Result<(), EngineError> {
        let word_index = index / 2;
        let dword_index = index % 2;
        let current = Self::current_word(
            builder,
            self.segment_id,
            self.word_offset + word_index as i64,
        );

        // Clear the dword
        let mask = 0xFFFF_FFFFu64 << (dword_index * 32);
        let cleared = current & !mask;

        let int_value = if type_ == Primitive::Float32 {
            i128::from((value.as_float()? as f32).to_bits())
        } else {
            let raw = value.as_int("negative?")?;
            if type_ == Primitive::Int32 && raw < 0 {
                raw + 4294967296
            } else {
                raw
            }
        };
        let new_value = cleared | (((int_value as u64) & 0xFFFF_FFFF) << (dword_index * 32));

        builder.write_word(
            self.segment_id,
            self.word_offset + word_index as i64,
            i128::from(new_value),
        )
    }

    /// `#write_eight_bytes`
    fn write_eight_bytes(
        &self,
        builder: &mut SegmentBuilder,
        index: u64,
        value: &Value,
        type_: Primitive,
    ) -> Result<(), EngineError> {
        let raw = value.as_int("|")?;
        let word_value = if type_ == Primitive::Float64 {
            i128::from(value.as_float()?.to_bits())
        } else if type_ == Primitive::Int64 && raw < 0 {
            raw + 18446744073709551616
        } else {
            raw
        };

        builder.write_word(
            self.segment_id,
            self.word_offset + index as i64,
            word_value & 0xFFFF_FFFF_FFFF_FFFF,
        )
    }
}

// ---------------------------------------------------------------------------
// SegmentBuilder
// ---------------------------------------------------------------------------

/// Builder for Cap'n Proto binary segments
/// (`Serializers::Capnproto::SegmentBuilder`).
#[derive(Debug, Clone, Default)]
pub struct SegmentBuilder {
    segments: Vec<Vec<u64>>,
    current_segment: Vec<u64>,
    current_segment_id: usize,
}

impl SegmentBuilder {
    /// `SegmentBuilder.new`
    pub fn new() -> Self {
        SegmentBuilder::default()
    }

    /// `#segments` — all segments including the current one.
    pub fn segments(&self) -> Vec<Vec<u64>> {
        if self.current_segment.is_empty() {
            self.segments.clone()
        } else {
            let mut all = self.segments.clone();
            all.push(self.current_segment.clone());
            all
        }
    }

    /// `#allocate(word_count)` — `[segment_id, word_offset]`.
    pub fn allocate(&mut self, word_count: i64) -> Result<(i64, i64), EngineError> {
        let segment_id = self.current_segment_id;
        let word_offset = self.current_segment.len();

        // Add placeholder words
        for _ in 0..word_count.max(0) {
            self.current_segment.push(0);
        }

        Ok((segment_id as i64, word_offset as i64))
    }

    /// `#write_word(segment_id, word_offset, value)`
    pub fn write_word(
        &mut self,
        segment_id: i64,
        word_offset: i64,
        value: i128,
    ) -> Result<(), EngineError> {
        let value = (value & 0xFFFF_FFFF_FFFF_FFFF) as u64;

        if segment_id == self.current_segment_id as i64 {
            // Writing to the current segment
            Self::write_at(&mut self.current_segment, word_offset, value);
        } else if segment_id >= 0 && (segment_id as usize) < self.segments.len() {
            // Writing to a finalized segment
            let index = segment_id as usize;
            Self::write_at(&mut self.segments[index], word_offset, value);
        } else {
            return Err(EngineError::Runtime(format!(
                "Invalid segment ID: {segment_id}"
            )));
        }

        Ok(())
    }

    /// Assign a word, extending the segment as Ruby's `Array#[]=`
    /// would (it pads with `nil`, which the reference then reads as 0).
    fn write_at(segment: &mut Vec<u64>, word_offset: i64, value: u64) {
        if word_offset < 0 {
            return;
        }

        let index = word_offset as usize;
        if index >= segment.len() {
            segment.resize(index + 1, 0);
        }
        segment[index] = value;
    }

    /// `#finalize_segment`
    pub fn finalize_segment(&mut self) {
        if !self.current_segment.is_empty() {
            self.segments
                .push(std::mem::take(&mut self.current_segment));
        }
        self.current_segment_id = self.segments.len();
    }

    /// `#build` — the final binary output.
    pub fn build(&mut self) -> Vec<u8> {
        // Finalize the current segment if it is not empty
        self.finalize_segment();

        if self.segments.is_empty() {
            return Vec::new();
        }

        // Build the segment table
        let segment_count = self.segments.len();

        // Segment table header: segment count - 1
        let mut output = Vec::new();
        output.extend_from_slice(&((segment_count - 1) as u32).to_le_bytes());

        // Segment sizes
        for segment in &self.segments {
            output.extend_from_slice(&(segment.len() as u32).to_le_bytes());
        }

        // Add padding when the segment count is even
        if segment_count % 2 == 0 {
            output.extend_from_slice(&0u32.to_le_bytes());
        }

        // Write segment data
        for segment in &self.segments {
            for word in segment {
                output.extend_from_slice(&word.to_le_bytes());
            }
        }

        output
    }

    /// `#current_position`
    pub fn current_position(&self) -> (i64, i64) {
        (
            self.current_segment_id as i64,
            self.current_segment.len() as i64,
        )
    }
}

// ---------------------------------------------------------------------------
// BinaryParser
// ---------------------------------------------------------------------------

/// Parser for Cap'n Proto binary format
/// (`Parsers::Capnproto::BinaryParser`).
#[derive(Debug, Clone, Copy)]
pub struct BinaryParser<'a> {
    schema: &'a Schema,
}

impl<'a> BinaryParser<'a> {
    /// `BinaryParser.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        BinaryParser { schema }
    }

    /// `#parse(data, root_type: nil)` — the root struct as a Hash with
    /// Symbol keys, exactly as the reference builds it.
    pub fn parse(&self, data: &[u8], root_type: Option<&str>) -> Result<Value, EngineError> {
        let segments = SegmentReader::new(data)?;

        // Root object is at segment 0, word 0: a pointer to the struct
        let root_pointer_word = segments.read_word(0, 0)?;

        let Pointer::Struct {
            offset,
            data_words,
            pointer_words,
        } = PointerDecoder::decode(root_pointer_word)
        else {
            return Err(EngineError::parse("Invalid root pointer"));
        };

        // Follow the pointer to the root struct
        let root_struct_offset = 1 + offset;
        let root_struct = StructReader::new(
            0,
            root_struct_offset,
            i64::from(data_words),
            i64::from(pointer_words),
        );

        // Determine the root type from the schema if not provided
        let root_type = match root_type {
            Some(name) => Some(name),
            None => self.schema.first_struct_name(),
        };
        let Some(root_type) = root_type else {
            return Err(EngineError::parse("No root type specified"));
        };

        let struct_def = self
            .schema
            .find_struct(root_type)
            .ok_or_else(|| EngineError::parse(format!("Struct type not found: {root_type}")))?;

        self.parse_struct(&segments, root_struct, struct_def)
    }

    /// `#parse_struct`
    fn parse_struct(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        struct_def: &StructDef,
    ) -> Result<Value, EngineError> {
        let mut result = RbMap::default();

        for field in &struct_def.fields {
            result.set_sym(
                field.name.clone(),
                self.parse_field(segments, struct_reader, field, struct_def)?,
            );
        }

        Ok(Value::Map(result))
    }

    /// `#parse_field`
    fn parse_field(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        field: &FieldDef,
        struct_def: &StructDef,
    ) -> Result<Value, EngineError> {
        if field.type_.primitive() {
            self.parse_primitive_field(segments, struct_reader, field)
        } else if field.type_.list() {
            self.parse_list_field(segments, struct_reader, field, struct_def)
        } else if Self::text_or_data_type(field) {
            self.parse_text_or_data_field(segments, struct_reader, field, struct_def)
        } else if field.type_.user() {
            self.parse_user_type_field(segments, struct_reader, field, struct_def)
        } else {
            Ok(Value::Nil)
        }
    }

    /// `#parse_primitive_field`
    fn parse_primitive_field(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        field: &FieldDef,
    ) -> Result<Value, EngineError> {
        let ordinal = field.ordinal()?;
        let type_ = field.type_.name();

        // Calculate word and offset based on type
        Ok(match type_ {
            "Bool" => Value::Bool(struct_reader.read_bool(segments, ordinal / 64, ordinal % 64)?),
            "Int8" => Value::Int(struct_reader.read_int8(segments, ordinal / 8, ordinal % 8)?),
            "UInt8" => Value::Int(struct_reader.read_uint8(segments, ordinal / 8, ordinal % 8)?),
            "Int16" => Value::Int(struct_reader.read_int16(segments, ordinal / 4, ordinal % 4)?),
            "UInt16" => {
                Value::Int(struct_reader.read_uint16(segments, ordinal / 4, ordinal % 4)?)
            }
            "Int32" => Value::Int(struct_reader.read_int32(segments, ordinal / 2, ordinal % 2)?),
            "UInt32" => {
                Value::Int(struct_reader.read_uint32(segments, ordinal / 2, ordinal % 2)?)
            }
            "Int64" => Value::Int(struct_reader.read_int64(segments, ordinal)?),
            "UInt64" => Value::Int(struct_reader.read_uint64(segments, ordinal)?),
            "Float32" => {
                Value::Float(struct_reader.read_float32(segments, ordinal / 2, ordinal % 2)?)
            }
            "Float64" => Value::Float(struct_reader.read_float64(segments, ordinal)?),
            "Void" => Value::Nil,
            _ => field.default_value.clone(),
        })
    }

    /// `#parse_list_field`
    fn parse_list_field(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        field: &FieldDef,
        struct_def: &StructDef,
    ) -> Result<Value, EngineError> {
        // Get the pointer index: count the non-primitive fields before it
        let pointer_index = Self::get_pointer_index(field, struct_def);

        let Some(Target::List {
            segment_id,
            word_offset,
            element_size,
            element_count,
        }) = struct_reader.follow_pointer(segments, pointer_index)?
        else {
            return Ok(Value::Nil);
        };

        let list_reader = ListReader::new(segment_id, word_offset, element_size, element_count);

        let element_type = field.type_.element_type().unwrap_or_default();

        // Check whether the element is Text or Data
        if element_type == "Text" {
            return list_reader.read_text(segments);
        } else if element_type == "Data" {
            return list_reader.read_data(segments);
        }

        // Parse list elements
        let mut elements = Vec::new();
        for i in 0..list_reader.length() {
            let value = if PRIMITIVE_TYPES.contains(&element_type) {
                list_reader.read_primitive(segments, i, type_to_symbol(element_type))?
            } else {
                // Struct element
                match self.schema.find_struct(element_type) {
                    Some(element_struct_def) => {
                        let element_struct = list_reader.read_struct(segments, i)?;
                        self.parse_struct(segments, element_struct, element_struct_def)?
                    }
                    // The reference maps an unresolvable element to nil
                    None => Value::Nil,
                }
            };
            elements.push(value);
        }

        Ok(Value::Array(elements))
    }

    /// `#parse_user_type_field`
    fn parse_user_type_field(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        field: &FieldDef,
        struct_def: &StructDef,
    ) -> Result<Value, EngineError> {
        // Check if it's an enum
        if let Some(enum_def) = self.schema.find_enum(field.type_.name()) {
            // Enums are stored as UInt16 in the data section
            let ordinal = field.ordinal()?;
            let value = struct_reader.read_uint16(segments, ordinal / 4, ordinal % 4)?;

            // Find the enum name by value
            return Ok(match enum_def.find_name_by_ordinal(value) {
                Some(name) => Value::Str(name.as_bytes().to_vec(), Enc::Utf8),
                None => Value::Int(value),
            });
        }

        // It's a struct — use the pointer index
        let pointer_index = Self::get_pointer_index(field, struct_def);

        let Some(Target::Struct {
            segment_id,
            word_offset,
            data_words,
            pointer_words,
        }) = struct_reader.follow_pointer(segments, pointer_index)?
        else {
            return Ok(Value::Nil);
        };

        let nested_struct = StructReader::new(segment_id, word_offset, data_words, pointer_words);

        let Some(nested_struct_def) = self.schema.find_struct(field.type_.name()) else {
            return Ok(Value::Nil);
        };

        self.parse_struct(segments, nested_struct, nested_struct_def)
    }

    /// `#parse_text_or_data_field`
    fn parse_text_or_data_field(
        &self,
        segments: &SegmentReader<'_>,
        struct_reader: StructReader,
        field: &FieldDef,
        struct_def: &StructDef,
    ) -> Result<Value, EngineError> {
        // Get the pointer index
        let pointer_index = Self::get_pointer_index(field, struct_def);

        let Some(Target::List {
            segment_id,
            word_offset,
            element_size,
            element_count,
        }) = struct_reader.follow_pointer(segments, pointer_index)?
        else {
            return Ok(Value::Nil);
        };

        let list_reader = ListReader::new(segment_id, word_offset, element_size, element_count);

        if field.type_.name() == "Text" {
            list_reader.read_text(segments)
        } else {
            list_reader.read_data(segments)
        }
    }

    /// `#get_pointer_index` — count the non-primitive fields before
    /// this one.
    fn get_pointer_index(field: &FieldDef, struct_def: &StructDef) -> i128 {
        let mut count = 0;
        for other in &struct_def.fields {
            if std::ptr::eq(other, field) {
                break;
            }
            if !other.type_.primitive() {
                count += 1;
            }
        }
        count
    }

    /// `#text_or_data_type?`
    fn text_or_data_type(field: &FieldDef) -> bool {
        matches!(field.type_.name(), "Text" | "Data")
    }
}

// ---------------------------------------------------------------------------
// BinarySerializer
// ---------------------------------------------------------------------------

/// Where a written struct landed (`#write_struct`'s location Hash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StructLocation {
    segment_id: i64,
    word_offset: i64,
    data_words: i64,
    pointer_words: i64,
}

/// Serializer for Cap'n Proto binary format
/// (`Serializers::Capnproto::BinarySerializer`).
#[derive(Debug, Clone, Copy)]
pub struct BinarySerializer<'a> {
    schema: &'a Schema,
}

impl<'a> BinarySerializer<'a> {
    /// `Serializers::Capnproto::BinarySerializer.new(schema)`
    pub fn new(schema: &'a Schema) -> Self {
        BinarySerializer { schema }
    }

    /// `#serialize(data, root_type: nil)`
    pub fn serialize(&self, data: &RbMap, root_type: Option<&str>) -> Result<Vec<u8>, EngineError> {
        // Determine the root type from the schema if not provided
        let root_type = match root_type {
            Some(name) => Some(name),
            None => self.schema.first_struct_name(),
        };
        let Some(root_type) = root_type else {
            return Err(EngineError::serialization("No root type specified"));
        };

        let struct_def = self.schema.find_struct(root_type).ok_or_else(|| {
            EngineError::serialization(format!("Struct type not found: {root_type}"))
        })?;

        let mut builder = SegmentBuilder::new();

        // Allocate the root pointer (1 word at position 0)
        builder.allocate(1)?;

        // Write the root struct and get its location
        let root_location = self.write_struct(&mut builder, data, struct_def)?;

        // Write the root pointer at position 0: it points to position 1,
        // so the offset from the pointer is 0.
        let pointer = PointerEncoder::encode_struct(
            0,
            root_location.data_words as u64,
            root_location.pointer_words as u64,
        );
        builder.write_word(0, 0, i128::from(pointer))?;

        // Build the final binary
        Ok(builder.build())
    }

    /// `#write_struct`
    fn write_struct(
        &self,
        builder: &mut SegmentBuilder,
        data: &RbMap,
        struct_def: &StructDef,
    ) -> Result<StructLocation, EngineError> {
        // Count the data and pointer words needed
        let data_words = Self::calculate_data_words(struct_def)?;
        let pointer_words = Self::calculate_pointer_words(struct_def)?;

        // Allocate space for the struct
        let (segment_id, word_offset) = builder.allocate(data_words + pointer_words)?;

        let struct_writer = StructWriter::new(segment_id, word_offset, data_words, pointer_words);

        // Write each field: `data[field.name.to_sym] || data[field.name]`
        for field in &struct_def.fields {
            let value = Self::field_value(data, &field.name);
            let Some(value) = value.filter(|value| value.truthy()) else {
                continue;
            };

            self.write_field(builder, struct_writer, field, value, struct_def)?;
        }

        Ok(StructLocation {
            segment_id,
            word_offset,
            data_words,
            pointer_words,
        })
    }

    /// `data[field.name.to_sym] || data[field.name]`
    fn field_value<'d>(data: &'d RbMap, name: &str) -> Option<&'d Value> {
        match data.get_sym(name) {
            Some(value) if value.truthy() => Some(value),
            _ => data.get_str(name),
        }
    }

    /// `#write_field`
    fn write_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        if field.type_.primitive() {
            self.write_primitive_field(builder, struct_writer, field, value)
        } else if field.type_.list() {
            self.write_list_field(builder, struct_writer, field, value, struct_def)
        } else if BinaryParser::text_or_data_type(field) {
            self.write_text_or_data_field(builder, struct_writer, field, value, struct_def)
        } else if field.type_.user() {
            self.write_user_type_field(builder, struct_writer, field, value, struct_def)
        } else {
            Ok(())
        }
    }

    /// `#write_primitive_field`
    fn write_primitive_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
    ) -> Result<(), EngineError> {
        let ordinal = field.ordinal()?;

        match field.type_.name() {
            "Bool" => struct_writer.write_bool(builder, ordinal / 64, ordinal % 64, value),
            "Int8" => struct_writer.write_int8(
                builder,
                ordinal / 8,
                ordinal % 8,
                value.as_int("negative?")?,
            ),
            "UInt8" => {
                struct_writer.write_uint8(builder, ordinal / 8, ordinal % 8, value.as_int("&")?)
            }
            "Int16" => struct_writer.write_int16(
                builder,
                ordinal / 4,
                ordinal % 4,
                value.as_int("negative?")?,
            ),
            "UInt16" => {
                struct_writer.write_uint16(builder, ordinal / 4, ordinal % 4, value.as_int("&")?)
            }
            "Int32" => struct_writer.write_int32(
                builder,
                ordinal / 2,
                ordinal % 2,
                value.as_int("negative?")?,
            ),
            "UInt32" => {
                struct_writer.write_uint32(builder, ordinal / 2, ordinal % 2, value.as_int("&")?)
            }
            "Int64" => struct_writer.write_int64(builder, ordinal, value.as_int("negative?")?),
            "UInt64" => struct_writer.write_uint64(builder, ordinal, value.as_int("&")?),
            "Float32" => {
                struct_writer.write_float32(builder, ordinal / 2, ordinal % 2, value.as_float()?)
            }
            "Float64" => struct_writer.write_float64(builder, ordinal, value.as_float()?),
            _ => Ok(()),
        }
    }

    /// `#write_list_field`
    fn write_list_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        let elements = value.as_array("empty?")?;
        if elements.is_empty() {
            return Ok(());
        }

        let element_type = field.type_.element_type().unwrap_or_default();

        // Handle Text specially
        if element_type == "Text" {
            return self.write_text_field(builder, struct_writer, field, value, struct_def);
        }

        // Determine the element size
        let element_size = PointerEncoder::element_size_for_type(element_type);
        let element_count = elements.len() as u64;

        // Allocate space for the list
        let words_needed = Self::calculate_list_words(element_size, element_count);
        let (segment_id, word_offset) = builder.allocate(words_needed)?;

        let list_writer = ListWriter::new(segment_id, word_offset, element_size, element_count);

        // Write elements
        for (i, elem) in elements.iter().enumerate() {
            if PRIMITIVE_TYPES.contains(&element_type) {
                list_writer.write_primitive(
                    builder,
                    i as u64,
                    elem,
                    type_to_symbol(element_type),
                )?;
            }
            // Struct elements are not written — as in the reference.
        }

        // The pointer index for this field
        let pointer_index = BinaryParser::get_pointer_index(field, struct_def);

        // Offset from the pointer position to the list
        let pointer_pos = struct_writer.pointer_position(pointer_index);
        let offset = word_offset - pointer_pos - 1;

        // Write the list pointer
        let pointer = PointerEncoder::encode_list(offset, element_size, element_count);
        struct_writer.write_pointer(builder, pointer_index, pointer)
    }

    /// `#write_text_or_data_field`
    fn write_text_or_data_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        if field.type_.name() == "Text" {
            self.write_text_field(builder, struct_writer, field, value, struct_def)
        } else {
            // Data field - similar to text but no encoding
            self.write_data_field(builder, struct_writer, field, value, struct_def)
        }
    }

    /// `#write_data_field`
    fn write_data_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        // Data is a byte list
        let content = value.as_bytes("bytesize")?;
        let element_count = content.len() as u64;

        // Calculate the words needed
        let words_needed = element_count.div_ceil(8) as i64;
        let (segment_id, word_offset) = builder.allocate(words_needed)?;

        let list_writer =
            ListWriter::new(segment_id, word_offset, ELEMENT_SIZE_BYTE, element_count);

        // Write the data
        list_writer.write_data(builder, value)?;

        self.write_field_pointer(
            builder,
            struct_writer,
            field,
            struct_def,
            word_offset,
            element_count,
        )
    }

    /// `#write_text_field`
    fn write_text_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        // Text is a byte list with a null terminator
        let bytes = value.as_bytes("bytes")?;
        let element_count = bytes.len() as u64 + 1;

        // Calculate the words needed
        let words_needed = element_count.div_ceil(8) as i64;
        let (segment_id, word_offset) = builder.allocate(words_needed)?;

        let list_writer =
            ListWriter::new(segment_id, word_offset, ELEMENT_SIZE_BYTE, element_count);

        // Write the text
        list_writer.write_text(builder, value)?;

        self.write_field_pointer(
            builder,
            struct_writer,
            field,
            struct_def,
            word_offset,
            element_count,
        )
    }

    /// The tail of `#write_text_field`/`#write_data_field`: point the
    /// field's pointer slot at the byte list just written.
    fn write_field_pointer(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        struct_def: &StructDef,
        word_offset: i64,
        element_count: u64,
    ) -> Result<(), EngineError> {
        // The pointer index for this field
        let pointer_index = BinaryParser::get_pointer_index(field, struct_def);

        // Offset from the pointer position to the list
        let pointer_pos = struct_writer.pointer_position(pointer_index);
        let offset = word_offset - pointer_pos - 1;

        let pointer = PointerEncoder::encode_list(offset, ELEMENT_SIZE_BYTE, element_count);
        struct_writer.write_pointer(builder, pointer_index, pointer)
    }

    /// `#write_user_type_field`
    fn write_user_type_field(
        &self,
        builder: &mut SegmentBuilder,
        struct_writer: StructWriter,
        field: &FieldDef,
        value: &Value,
        struct_def: &StructDef,
    ) -> Result<(), EngineError> {
        // Check if it's an enum
        if let Some(enum_def) = self.schema.find_enum(field.type_.name()) {
            // Enums are stored as UInt16
            let ordinal_value = match value.to_name() {
                Some(name) => enum_def.find_value(&name).unwrap_or(0),
                None => value.as_int("to_i")?,
            };
            let ordinal = field.ordinal()?;
            return struct_writer.write_uint16(builder, ordinal / 4, ordinal % 4, ordinal_value);
        }

        // It's a struct — write it recursively
        let Some(nested_struct_def) = self.schema.find_struct(field.type_.name()) else {
            return Ok(());
        };

        let nested_data = match value {
            Value::Map(map) => map.clone(),
            // The reference indexes the value like a Hash; anything else
            // behaves as an empty one.
            _ => RbMap::default(),
        };
        let nested_location = self.write_struct(builder, &nested_data, nested_struct_def)?;

        // The pointer index for this field
        let pointer_index = BinaryParser::get_pointer_index(field, struct_def);

        // Offset from the pointer position to the struct
        let pointer_pos = struct_writer.pointer_position(pointer_index);
        let offset = nested_location.word_offset - pointer_pos - 1;

        let pointer = PointerEncoder::encode_struct(
            offset,
            nested_location.data_words as u64,
            nested_location.pointer_words as u64,
        );
        struct_writer.write_pointer(builder, pointer_index, pointer)
    }

    /// `#calculate_data_words`
    fn calculate_data_words(struct_def: &StructDef) -> Result<i64, EngineError> {
        // Cap'n Proto packs fields by size; the data section is as tall
        // as the highest word any primitive field lands in.
        let mut max_word = 0i128;

        for field in &struct_def.fields {
            if !field.type_.primitive() {
                continue;
            }

            let ordinal = field.ordinal()?;
            let word_index = match field.type_.name() {
                // 64 bools per word
                "Bool" => ordinal / 64,
                // 8 bytes per word
                "Int8" | "UInt8" => ordinal / 8,
                // 4 shorts per word
                "Int16" | "UInt16" => ordinal / 4,
                // 2 ints per word
                "Int32" | "UInt32" | "Float32" => ordinal / 2,
                // 1 long per word
                "Int64" | "UInt64" | "Float64" => ordinal,
                _ => 0,
            };

            max_word = max_word.max(word_index);
        }

        Ok((max_word + 1) as i64)
    }

    /// `#calculate_pointer_words`
    fn calculate_pointer_words(struct_def: &StructDef) -> Result<i64, EngineError> {
        // Pointer fields use separate ordinals
        let mut max_pointer_ordinal: Option<i128> = None;

        for field in &struct_def.fields {
            if field.type_.primitive() {
                continue;
            }

            let ordinal = field.ordinal()?;
            max_pointer_ordinal = Some(match max_pointer_ordinal {
                Some(current) => current.max(ordinal),
                None => ordinal,
            });
        }

        Ok(match max_pointer_ordinal {
            Some(ordinal) => (ordinal + 1) as i64,
            None => 0,
        })
    }

    /// `#calculate_list_words`
    fn calculate_list_words(element_size: u64, count: u64) -> i64 {
        match element_size {
            ELEMENT_SIZE_VOID => 0,
            ELEMENT_SIZE_BIT => count.div_ceil(64) as i64,
            ELEMENT_SIZE_BYTE => count.div_ceil(8) as i64,
            ELEMENT_SIZE_TWO_BYTES => count.div_ceil(4) as i64,
            ELEMENT_SIZE_FOUR_BYTES => count.div_ceil(2) as i64,
            ELEMENT_SIZE_EIGHT_BYTES | ELEMENT_SIZE_POINTER => count as i64,
            // Inline composite
            _ => count as i64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person_schema() -> Schema {
        Schema {
            structs: vec![StructDef {
                name: "Person".to_string(),
                fields: vec![
                    FieldDef {
                        name: "id".to_string(),
                        ordinal: Some(0),
                        type_: CapType::Named("UInt32".to_string()),
                        default_value: Value::Nil,
                    },
                    FieldDef {
                        name: "name".to_string(),
                        ordinal: Some(0),
                        type_: CapType::Named("Text".to_string()),
                        default_value: Value::Nil,
                    },
                    FieldDef {
                        name: "active".to_string(),
                        ordinal: Some(1),
                        type_: CapType::Named("Bool".to_string()),
                        default_value: Value::Nil,
                    },
                ],
            }],
            enums: Vec::new(),
        }
    }

    fn data(entries: &[(&str, Value)]) -> RbMap {
        let mut map = RbMap::default();
        for (name, value) in entries {
            map.set_sym(*name, value.clone());
        }
        map
    }

    #[test]
    fn segment_builder_round_trips_words() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(2).unwrap();
        builder.write_word(0, 0, 0x1234567890ABCDEF).unwrap();
        builder.write_word(0, 1, 0x1111111111111111).unwrap();

        let data = builder.build();
        let reader = SegmentReader::new(&data).unwrap();

        assert_eq!(reader.segment_count(), 1);
        assert_eq!(reader.read_word(0, 0).unwrap(), 0x1234567890ABCDEF);
        assert_eq!(reader.read_word(0, 1).unwrap(), 0x1111111111111111);
        assert_eq!(reader.segment_size(0).unwrap(), 2);
    }

    #[test]
    fn segment_builder_pads_an_even_segment_count() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        builder.finalize_segment();
        builder.allocate(1).unwrap();

        let data = builder.build();
        // 4 (count) + 8 (two sizes) + 4 (padding) + 16 (two words)
        assert_eq!(data.len(), 4 + 8 + 4 + 16);

        let reader = SegmentReader::new(&data).unwrap();
        assert_eq!(reader.segment_count(), 2);
    }

    #[test]
    fn segment_builder_rejects_an_unknown_segment() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();

        assert_eq!(
            builder.write_word(3, 0, 0).unwrap_err(),
            EngineError::Runtime("Invalid segment ID: 3".to_string())
        );
    }

    #[test]
    fn segment_reader_bounds_checks_match_the_reference() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        let data = builder.build();
        let reader = SegmentReader::new(&data).unwrap();

        assert_eq!(
            reader.read_word(5, 0).unwrap_err(),
            EngineError::Argument("Invalid segment ID".to_string())
        );
        assert_eq!(
            reader.read_word(0, -1).unwrap_err(),
            EngineError::Argument("Invalid word offset".to_string())
        );
        assert_eq!(
            reader.read_word(0, 10).unwrap_err(),
            EngineError::Argument("Offset out of bounds".to_string())
        );
        assert_eq!(
            reader.read_bytes(0, 100, 8).unwrap_err(),
            EngineError::Argument("Offset out of bounds".to_string())
        );
        assert!(reader.segment_exists(0));
        assert!(!reader.segment_exists(5));
        assert!(!reader.segment_exists(-1));
    }

    #[test]
    fn empty_data_yields_no_segments() {
        let reader = SegmentReader::new(&[]).unwrap();
        assert_eq!(reader.segment_count(), 0);
    }

    #[test]
    fn pointer_round_trips_through_the_encoder() {
        let pointer = PointerEncoder::encode_struct(1, 2, 1);
        assert_eq!(
            PointerDecoder::decode(pointer),
            Pointer::Struct {
                offset: 1,
                data_words: 2,
                pointer_words: 1
            }
        );

        let pointer = PointerEncoder::encode_list(2, 5, 10);
        assert_eq!(
            PointerDecoder::decode(pointer),
            Pointer::List {
                offset: 2,
                element_size: 5,
                element_count: 10
            }
        );

        let pointer = PointerEncoder::encode_far(3, 100, false);
        assert_eq!(
            PointerDecoder::decode(pointer),
            Pointer::Far {
                offset: 100,
                segment_id: 3,
                double_far: false
            }
        );

        let pointer = PointerEncoder::encode_far(3, 100, true);
        assert_eq!(
            PointerDecoder::decode(pointer),
            Pointer::Far {
                offset: 100,
                segment_id: 3,
                double_far: true
            }
        );

        assert_eq!(
            PointerDecoder::decode(0),
            Pointer::Null,
            "a zero word is a null pointer"
        );
        assert!(PointerDecoder::null_pointer(0));
        assert_eq!(PointerEncoder::encode_null(), 0);
        assert_eq!(
            PointerDecoder::decode(PointerEncoder::encode_capability(42)),
            Pointer::Capability { index: 42 }
        );
    }

    #[test]
    fn element_sizes_match_the_reference() {
        assert_eq!(PointerEncoder::element_size_for_type("Void"), 0);
        assert_eq!(PointerEncoder::element_size_for_type("Bool"), 1);
        assert_eq!(PointerEncoder::element_size_for_type("UInt8"), 2);
        assert_eq!(PointerEncoder::element_size_for_type("UInt16"), 3);
        assert_eq!(PointerEncoder::element_size_for_type("UInt32"), 4);
        assert_eq!(PointerEncoder::element_size_for_type("UInt64"), 5);
        // User types and Text/Data
        assert_eq!(PointerEncoder::element_size_for_type("Text"), 6);
    }

    #[test]
    fn struct_writer_packs_a_primitives_word() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        let writer = StructWriter::new(0, 0, 1, 0);

        writer.write_uint32(&mut builder, 0, 0, 42).unwrap();
        writer.write_uint32(&mut builder, 0, 1, 7).unwrap();

        let data = builder.build();
        let reader = SegmentReader::new(&data).unwrap();
        let word = reader.read_word(0, 0).unwrap();

        assert_eq!(word & 0xFFFF_FFFF, 42);
        assert_eq!(word >> 32, 7);
    }

    #[test]
    fn struct_writer_sign_converts() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        let writer = StructWriter::new(0, 0, 1, 0);

        writer.write_int32(&mut builder, 0, 0, -1).unwrap();

        let data = builder.build();
        let reader = SegmentReader::new(&data).unwrap();
        let reader_struct = StructReader::new(0, 0, 1, 0);
        assert_eq!(reader_struct.read_int32(&reader, 0, 0).unwrap(), -1);
    }

    #[test]
    fn serializes_then_parses_a_struct() {
        let schema = person_schema();
        let buffer = BinarySerializer::new(&schema)
            .serialize(
                &data(&[
                    ("id", Value::Int(42)),
                    ("name", Value::Str(b"Alice".to_vec(), Enc::Utf8)),
                    ("active", Value::Bool(true)),
                ]),
                Some("Person"),
            )
            .unwrap();

        let parsed = BinaryParser::new(&schema)
            .parse(&buffer, Some("Person"))
            .unwrap();
        let Value::Map(map) = parsed else {
            panic!("expected a struct, got {parsed:?}");
        };

        assert_eq!(map.get_sym("id"), Some(&Value::Int(42)));
        assert_eq!(
            map.get_sym("name"),
            Some(&Value::Str(b"Alice".to_vec(), Enc::Utf8))
        );
        assert_eq!(map.get_sym("active"), Some(&Value::Bool(true)));
    }

    #[test]
    fn a_null_pointer_reads_back_as_nil() {
        let schema = Schema {
            structs: vec![StructDef {
                name: "Test".to_string(),
                fields: vec![FieldDef {
                    name: "text".to_string(),
                    ordinal: Some(0),
                    type_: CapType::Named("Text".to_string()),
                    default_value: Value::Nil,
                }],
            }],
            enums: Vec::new(),
        };

        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        // A struct pointer with one pointer word, then the null pointer.
        builder
            .write_word(0, 0, i128::from(PointerEncoder::encode_struct(0, 0, 1)))
            .unwrap();
        builder.allocate(1).unwrap();
        let data = builder.build();

        let parsed = BinaryParser::new(&schema)
            .parse(&data, Some("Test"))
            .unwrap();
        let Value::Map(map) = parsed else {
            panic!("expected a struct, got {parsed:?}");
        };

        assert_eq!(map.get_sym("text"), Some(&Value::Nil));
    }

    #[test]
    fn a_list_pointer_at_the_root_is_rejected() {
        let schema = person_schema();
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        builder
            .write_word(0, 0, i128::from(PointerEncoder::encode_list(0, 1, 1)))
            .unwrap();
        let data = builder.build();

        assert_eq!(
            BinaryParser::new(&schema)
                .parse(&data, Some("Person"))
                .unwrap_err(),
            EngineError::parse("Invalid root pointer")
        );
    }

    #[test]
    fn an_unknown_struct_type_raises_the_reference_message() {
        let schema = Schema::default();
        let mut builder = SegmentBuilder::new();
        builder.allocate(2).unwrap();
        // A struct pointer to a one-word struct, then the struct itself.
        builder
            .write_word(0, 0, i128::from(PointerEncoder::encode_struct(0, 1, 0)))
            .unwrap();
        let data = builder.build();

        assert_eq!(
            BinaryParser::new(&schema)
                .parse(&data, Some("NonExistent"))
                .unwrap_err(),
            EngineError::parse("Struct type not found: NonExistent")
        );
    }

    #[test]
    fn serializer_errors_without_a_root_type() {
        let schema = Schema::default();
        let serializer = BinarySerializer::new(&schema);

        assert_eq!(
            serializer.serialize(&RbMap::default(), None).unwrap_err(),
            EngineError::serialization("No root type specified")
        );
        assert_eq!(
            serializer
                .serialize(&RbMap::default(), Some("NonExistent"))
                .unwrap_err(),
            EngineError::serialization("Struct type not found: NonExistent")
        );
    }

    #[test]
    fn a_list_of_primitives_round_trips() {
        let schema = Schema {
            structs: vec![StructDef {
                name: "Numbers".to_string(),
                fields: vec![FieldDef {
                    name: "values".to_string(),
                    ordinal: Some(0),
                    type_: CapType::List("UInt32".to_string()),
                    default_value: Value::Nil,
                }],
            }],
            enums: Vec::new(),
        };

        let buffer = BinarySerializer::new(&schema)
            .serialize(
                &data(&[(
                    "values",
                    Value::Array(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
                )]),
                Some("Numbers"),
            )
            .unwrap();

        let parsed = BinaryParser::new(&schema)
            .parse(&buffer, Some("Numbers"))
            .unwrap();
        let Value::Map(map) = parsed else {
            panic!("expected a struct, got {parsed:?}");
        };

        assert_eq!(
            map.get_sym("values"),
            Some(&Value::Array(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3)
            ]))
        );
    }

    #[test]
    fn list_words_match_the_reference() {
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_VOID, 5),
            0
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_BIT, 65),
            2
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_BYTE, 9),
            2
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_TWO_BYTES, 5),
            2
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_FOUR_BYTES, 3),
            2
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_EIGHT_BYTES, 3),
            3
        );
        assert_eq!(
            BinarySerializer::calculate_list_words(ELEMENT_SIZE_POINTER, 3),
            3
        );
    }

    #[test]
    fn list_reader_reports_its_contract_errors() {
        let mut builder = SegmentBuilder::new();
        builder.allocate(1).unwrap();
        let data = builder.build();
        let segments = SegmentReader::new(&data).unwrap();

        let byte_list = ListReader::new(0, 0, ELEMENT_SIZE_BYTE, 4);
        assert_eq!(
            byte_list
                .read_primitive(&segments, 10, Primitive::UInt8)
                .unwrap_err(),
            EngineError::Argument("Index out of bounds".to_string())
        );

        let eight_list = ListReader::new(0, 0, ELEMENT_SIZE_EIGHT_BYTES, 4);
        assert_eq!(
            eight_list.read_text(&segments).unwrap_err(),
            EngineError::Runtime("Not a text list".to_string())
        );

        let pointer_list = ListReader::new(0, 0, ELEMENT_SIZE_POINTER, 1);
        assert_eq!(
            pointer_list
                .read_primitive(&segments, 0, Primitive::UInt8)
                .unwrap_err(),
            EngineError::Runtime("Cannot read primitive from this list type".to_string())
        );

        assert_eq!(
            byte_list.read_pointer(&segments, 0).unwrap_err(),
            EngineError::Runtime("List elements are not pointers".to_string())
        );

        assert_eq!(
            byte_list.read_struct(&segments, 0).unwrap_err(),
            EngineError::Runtime("List elements are not structs".to_string())
        );
    }

    #[test]
    fn text_round_trips_with_its_null_terminator() {
        let mut builder = SegmentBuilder::new();
        let (segment_id, word_offset) = builder.allocate(2).unwrap();
        let writer = ListWriter::new(segment_id, word_offset, ELEMENT_SIZE_BYTE, 6);
        writer
            .write_text(&mut builder, &Value::Str(b"hello".to_vec(), Enc::Utf8))
            .unwrap();

        let data = builder.build();
        let segments = SegmentReader::new(&data).unwrap();
        let reader = ListReader::new(0, 0, ELEMENT_SIZE_BYTE, 6);

        assert_eq!(
            reader.read_text(&segments).unwrap(),
            Value::Str(b"hello".to_vec(), Enc::Utf8)
        );
        assert_eq!(
            reader.read_data(&segments).unwrap(),
            Value::Str(b"hello\x00".to_vec(), Enc::Binary)
        );
    }

    #[test]
    fn primitive_types_classify_like_the_reference() {
        assert!(CapType::Named("Bool".to_string()).primitive());
        assert!(CapType::Named("AnyPointer".to_string()).primitive());
        assert!(!CapType::Named("Text".to_string()).primitive());
        assert!(CapType::Named("Text".to_string()).user());
        assert!(!CapType::Named("Bool".to_string()).user());
        assert!(CapType::List("UInt32".to_string()).list());
        assert!(!CapType::List("UInt32".to_string()).user());
        assert!(!CapType::Other.user());
        assert!(!CapType::Other.list());
        assert!(!CapType::Other.primitive());
    }

    #[test]
    fn enums_resolve_names_and_ordinals() {
        let schema = Schema {
            structs: Vec::new(),
            enums: vec![EnumDef {
                name: "Type".to_string(),
                values: vec![("mobile".to_string(), 0), ("home".to_string(), 1)],
            }],
        };

        let enum_def = schema.find_enum("Type").unwrap();
        assert_eq!(enum_def.find_name_by_ordinal(1), Some("home"));
        assert_eq!(enum_def.find_name_by_ordinal(9), None);
        assert_eq!(enum_def.find_value("mobile"), Some(0));
    }
}
