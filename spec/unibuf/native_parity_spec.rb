# frozen_string_literal: true

require "spec_helper"
require "unibuf/serializers/flatbuffers/binary_serializer"
require "unibuf/serializers/capnproto/binary_serializer"

# Tier parity: every routed entry point is exercised twice — once through
# the Rust engine (UNIBUF::Native) and once through the pure-Ruby
# implementation — and the results are asserted identical. This is what
# keeps the two tiers honest: the Ruby code is the algorithmic reference,
# so a divergence is a bug in the Rust port, never a behaviour change.
RSpec.describe Unibuf::Native do
  def normalize(value)
    case value
    when Unibuf::Models::Message
      value.fields.map { |field| [field.name, normalize(field.value)] }
    when Hash
      value.map { |key, item| [key, normalize(item)] }
    when Array
      value.map { |item| normalize(item) }
    when String
      # Encoding is part of the contract: decoded text is UTF-8, payload
      # bytes are BINARY.
      [value.encoding.name, value.bytes]
    else
      value
    end
  end

  # Run the block on the native tier, then again with the engine switched
  # off, and assert both tiers agree.
  def expect_tier_parity(&block)
    native = yield
    ruby = with_pure_ruby_tier(&block)

    expect(normalize(ruby)).to eq(normalize(native))
    native
  end

  # Switch the engine off for the duration of the block only.
  def with_pure_ruby_tier
    allow(Unibuf::Native).to receive(:available?).and_return(false)
    yield
  ensure
    allow(Unibuf::Native).to receive(:available?).and_call_original
  end

  def capture_error
    yield
    nil
  rescue StandardError => e
    e
  end

  # Assert both tiers raise the same class with the same message.
  def expect_tier_parity_on_error(&block)
    native = capture_error(&block)
    expect(native).to be_a(StandardError), "native tier did not raise"

    ruby = with_pure_ruby_tier { capture_error(&block) }

    expect(ruby.class).to eq(native.class)
    expect(ruby.message).to eq(native.message)
    native
  end

  # ===========================================================================
  # Protocol Buffers binary (wire) format
  # ===========================================================================

  describe "Protocol Buffers wire format" do
    let(:all_scalars) do
      %w[int32 int64 uint32 uint64 sint32 sint64 fixed32 fixed64 sfixed32
         sfixed64 float double bool string bytes].each_with_index.map do |type, index|
        Unibuf::Models::FieldDefinition.new(
          name: "f#{index}_#{type}",
          number: index + 1,
          type: type,
        )
      end
    end

    let(:scalar_values) do
      [
        2147483647, # int32
        9223372036854775807, # int64
        4294967295, # uint32
        18446744073709551615, # uint64
        -2147483648, # sint32
        -9223372036854775808, # sint64
        4294967295, # fixed32
        18446744073709551615, # fixed64
        -2147483648, # sfixed32
        -9223372036854775808, # sfixed64
        3.14, # float
        2.718281828459045, # double
        true, # bool
        "hello", # string
        "\x00\xFF\x10".b, # bytes
      ]
    end

    let(:scalar_schema) do
      Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(name: "Scalars", fields: all_scalars),
        ],
      )
    end

    def scalar_message(schema, values)
      fields = schema.messages.first.fields.zip(values).map do |field_def, value|
        { "name" => field_def.name, "value" => value }
      end
      Unibuf::Models::Message.new("fields" => fields)
    end

    it "serializes every scalar wire type to the same bytes" do
      message = scalar_message(scalar_schema, scalar_values)
      bytes = expect_tier_parity do
        Unibuf::Serializers::BinarySerializer.new(scalar_schema).serialize(message)
      end

      expect(bytes.encoding).to eq(Encoding::BINARY)
    end

    it "parses every scalar wire type to the same values" do
      message = scalar_message(scalar_schema, scalar_values)
      bytes = Unibuf::Serializers::BinarySerializer.new(scalar_schema).serialize(message)

      parsed = expect_tier_parity do
        Unibuf::Parsers::Binary::WireFormatParser.new(scalar_schema).parse(bytes)
      end

      values = parsed.fields.map(&:value)
      expect(values[0]).to eq(2147483647) # int32
      expect(values[3]).to eq(18446744073709551615) # uint64
      expect(values[10]).to be_within(0.001).of(3.14) # float (32-bit)
      expect(values[11]).to eq(2.718281828459045) # double
      expect(values[12]).to be(true) # bool
      expect(values[13]).to eq("hello") # string
      expect(values[14]).to eq("\x00\xFF\x10".b) # bytes
    end

    it "round-trips nested messages" do
      inner = Unibuf::Models::MessageDefinition.new(
        name: "Inner",
        fields: [
          Unibuf::Models::FieldDefinition.new(name: "id", number: 1, type: "int32"),
          Unibuf::Models::FieldDefinition.new(name: "label", number: 2, type: "string"),
        ],
      )
      outer = Unibuf::Models::MessageDefinition.new(
        name: "Outer",
        fields: [
          Unibuf::Models::FieldDefinition.new(name: "nested", number: 1, type: "Inner"),
          Unibuf::Models::FieldDefinition.new(name: "flag", number: 2, type: "bool"),
        ],
      )
      schema = Unibuf::Models::Schema.new(messages: [outer, inner])
      message = Unibuf::Models::Message.new(
        "fields" => [
          {
            "name" => "nested",
            "value" => {
              "fields" => [
                { "name" => "id", "value" => 7 },
                { "name" => "label", "value" => "seven" },
              ],
            },
          },
          { "name" => "flag", "value" => true },
        ],
      )

      bytes = expect_tier_parity do
        Unibuf::Serializers::BinarySerializer.new(schema).serialize(message, message_type: "Outer")
      end
      parsed = expect_tier_parity do
        Unibuf::Parsers::Binary::WireFormatParser.new(schema)
          .parse(bytes, message_type: "Outer")
      end

      expect(parsed.find_field("nested").as_message.find_field("id").value).to eq(7)
    end

    it "skips unknown fields on both tiers" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Known",
            fields: [Unibuf::Models::FieldDefinition.new(name: "a", number: 1, type: "int32")],
          ),
        ],
      )
      # Field 2 is not in the schema.
      data = [0x08, 0x2A, 0x10, 0x01].pack("C*")

      parsed = expect_tier_parity do
        Unibuf::Parsers::Binary::WireFormatParser.new(schema).parse(data)
      end

      expect(parsed.fields.map(&:value)).to eq([42])
    end

    it "serializes fields the schema does not know by skipping them" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Known",
            fields: [Unibuf::Models::FieldDefinition.new(name: "a", number: 1, type: "int32")],
          ),
        ],
      )
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "unknown", "value" => 1 },
          { "name" => "a", "value" => 5 },
        ],
      )

      bytes = expect_tier_parity do
        Unibuf::Serializers::BinarySerializer.new(schema).serialize(message)
      end

      expect(bytes.bytes).to eq([0x08, 0x05])
    end

    it "encodes a negative int32 as nothing at all, on both tiers" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "T",
            fields: [Unibuf::Models::FieldDefinition.new(name: "a", number: 1, type: "int32")],
          ),
        ],
      )
      message = Unibuf::Models::Message.new("fields" => [{ "name" => "a", "value" => -1 }])

      bytes = expect_tier_parity do
        Unibuf::Serializers::BinarySerializer.new(schema).serialize(message)
      end

      # The reference loops `while value.positive?`, so only the tag remains.
      expect(bytes.bytes).to eq([0x08])
    end

    it "raises the same argument errors" do
      parser = Unibuf::Parsers::Binary::WireFormatParser.new(scalar_schema)

      expect_tier_parity_on_error { parser.parse(nil) }
      expect_tier_parity_on_error { parser.parse("") }
      expect_tier_parity_on_error do
        Unibuf::Serializers::BinarySerializer.new(scalar_schema).serialize(nil)
      end
    end

    it "raises the same parse errors on malformed data" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "T",
            fields: [Unibuf::Models::FieldDefinition.new(name: "a", number: 1, type: "int32")],
          ),
        ],
      )
      parser = Unibuf::Parsers::Binary::WireFormatParser.new(schema)

      # An unsupported wire type, a truncated varint, a truncated 64-bit
      # value and a truncated length-delimited value.
      expect_tier_parity_on_error { parser.parse([0x0B].pack("C")) }
      expect_tier_parity_on_error { parser.parse([0x08, 0x80].pack("CC")) }
      expect_tier_parity_on_error { parser.parse([0x09, 0x01].pack("CC")) }
      expect_tier_parity_on_error { parser.parse([0x0A, 0x10, 0x01].pack("CCC")) }
    end

    it "raises the same serialization error for an unknown message type" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Outer",
            fields: [Unibuf::Models::FieldDefinition.new(name: "nested", number: 1, type: "Missing")],
          ),
        ],
      )
      message = Unibuf::Models::Message.new(
        "fields" => [{ "name" => "nested", "value" => { "fields" => [] } }],
      )

      expect_tier_parity_on_error do
        Unibuf::Serializers::BinarySerializer.new(schema).serialize(message)
      end
    end

    it "raises the same coercion error when a message field holds a scalar" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Outer",
            fields: [
              Unibuf::Models::FieldDefinition.new(name: "nested", number: 1, type: "Inner"),
              Unibuf::Models::FieldDefinition.new(name: "id", number: 2, type: "int32"),
            ],
          ),
          Unibuf::Models::MessageDefinition.new(
            name: "Inner",
            fields: [Unibuf::Models::FieldDefinition.new(name: "id", number: 1, type: "int32")],
          ),
        ],
      )
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "nested", "value" => 5 },
          { "name" => "id", "value" => 1 },
        ],
      )

      expect_tier_parity_on_error do
        Unibuf::Serializers::BinarySerializer.new(schema).serialize(message, message_type: "Outer")
      end
    end
  end

  # ===========================================================================
  # FlatBuffers
  # ===========================================================================

  describe "FlatBuffers binary format" do
    def fb_field(name, type)
      Unibuf::Models::Flatbuffers::FieldDefinition.new(name: name, type: type)
    end

    let(:monster_schema) do
      Unibuf::Models::Flatbuffers::Schema.new(
        root_type: "Monster",
        tables: [
          Unibuf::Models::Flatbuffers::TableDefinition.new(
            name: "Monster",
            fields: [fb_field("hp", "int"), fb_field("name", "string")],
          ),
        ],
      )
    end

    let(:scalar_schema) do
      Unibuf::Models::Flatbuffers::Schema.new(
        root_type: "Test",
        tables: [
          Unibuf::Models::Flatbuffers::TableDefinition.new(
            name: "Test",
            fields: [
              fb_field("byte_val", "byte"),
              fb_field("ubyte_val", "ubyte"),
              fb_field("short_val", "short"),
              fb_field("ushort_val", "ushort"),
              fb_field("int_val", "int"),
              fb_field("uint_val", "uint"),
              fb_field("long_val", "long"),
              fb_field("ulong_val", "ulong"),
              fb_field("float_val", "float"),
              fb_field("double_val", "double"),
              fb_field("bool_val", "bool"),
              fb_field("name", "string"),
            ],
          ),
        ],
      )
    end

    let(:scalar_data) do
      {
        "byte_val" => -42,
        "ubyte_val" => 200,
        "short_val" => -1000,
        "ushort_val" => 60000,
        "int_val" => 500000,
        "uint_val" => 4294967295,
        "long_val" => -1234567890123,
        "ulong_val" => 18446744073709551615,
        "float_val" => 3.14,
        "double_val" => 2.718281828459045,
        "bool_val" => true,
        "name" => "Orc",
      }
    end

    it "serializes every scalar type to the same buffer" do
      bytes = expect_tier_parity do
        Unibuf::Serializers::Flatbuffers::BinarySerializer.new(scalar_schema).serialize(scalar_data)
      end

      expect(bytes.encoding).to eq(Encoding::BINARY)
      expect(bytes[0, 4].bytes).to eq([4, 0, 0, 0])
    end

    it "parses every scalar type to the same values" do
      bytes = Unibuf::Serializers::Flatbuffers::BinarySerializer.new(scalar_schema)
        .serialize(scalar_data)

      parsed = expect_tier_parity do
        Unibuf::Parsers::Flatbuffers::BinaryParser.new(scalar_schema).parse(bytes)
      end

      expect(parsed["byte_val"]).to eq(-42)
      expect(parsed["ulong_val"]).to eq(18446744073709551615)
      expect(parsed["float_val"]).to be_within(0.01).of(3.14)
      expect(parsed["name"]).to eq("Orc")
      expect(parsed["name"].encoding).to eq(Encoding::UTF_8)
    end

    it "round-trips a table with an absent optional field" do
      data = { "hp" => 150 }

      bytes = expect_tier_parity do
        Unibuf::Serializers::Flatbuffers::BinarySerializer.new(monster_schema).serialize(data)
      end
      parsed = expect_tier_parity do
        Unibuf::Parsers::Flatbuffers::BinaryParser.new(monster_schema).parse(bytes)
      end

      expect(parsed).to eq("hp" => 150)
    end

    it "reads a vector field on both tiers" do
      schema = Unibuf::Models::Flatbuffers::Schema.new(
        root_type: "Table",
        tables: [
          Unibuf::Models::Flatbuffers::TableDefinition.new(
            name: "Table",
            fields: [fb_field("hp", "int"), fb_field("values", { vector: "int" })],
          ),
        ],
      )
      # Build the buffer by hand: the reference serializer writes vectors as
      # absent, so a vector read needs a known-good layout.
      buffer = [
        4, 0, 0, 0,          # root offset -> table at 4
        244, 255, 255, 255,  # table soffset -12 -> vtable at 16
        150, 0, 0, 0,        # hp = 150 (field offset 4)
        12, 0, 0, 0,         # values: uoffset from 12 to the vector at 24
        8, 0,                # vtable size 8
        12, 0,               # object size 12
        4, 0,                # field offset: hp at 4
        8, 0,                # field offset: values at 8
        3, 0, 0, 0,          # vector length 3
        1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0
      ].pack("C*")

      parsed = expect_tier_parity do
        Unibuf::Parsers::Flatbuffers::BinaryParser.new(schema).parse(buffer)
      end

      expect(parsed).to eq("hp" => 150, "values" => [1, 2, 3])
    end

    it "reads an enum field as its name on both tiers" do
      schema = Unibuf::Models::Flatbuffers::Schema.new(
        root_type: "Table",
        tables: [
          Unibuf::Models::Flatbuffers::TableDefinition.new(
            name: "Table",
            fields: [fb_field("color", "Color")],
          ),
        ],
        enums: [
          Unibuf::Models::Flatbuffers::EnumDefinition.new(
            name: "Color",
            type: "ubyte",
            values: { "Red" => 0, "Green" => 1 },
          ),
        ],
      )
      buffer = [
        4, 0, 0, 0,          # root offset -> table at 4
        248, 255, 255, 255,  # table soffset -8 -> vtable at 12
        1, 0, 0, 0,          # color = Green (field offset 4)
        6, 0,                # vtable size 6
        8, 0,                # object size 8
        4, 0 # field offset: color at 4
      ].pack("C*")

      parsed = expect_tier_parity do
        Unibuf::Parsers::Flatbuffers::BinaryParser.new(schema).parse(buffer)
      end

      expect(parsed).to eq("color" => "Green")
    end

    it "raises the same argument and parse errors" do
      parser = Unibuf::Parsers::Flatbuffers::BinaryParser.new(monster_schema)
      serializer = Unibuf::Serializers::Flatbuffers::BinarySerializer.new(monster_schema)

      expect_tier_parity_on_error { parser.parse(nil) }
      expect_tier_parity_on_error { parser.parse("") }
      expect_tier_parity_on_error { serializer.serialize(nil) }

      missing = Unibuf::Models::Flatbuffers::Schema.new(root_type: "Missing", tables: [])
      expect_tier_parity_on_error do
        Unibuf::Parsers::Flatbuffers::BinaryParser.new(missing).parse([4].pack("L<"))
      end
      expect_tier_parity_on_error do
        Unibuf::Serializers::Flatbuffers::BinarySerializer.new(missing).serialize({})
      end
    end
  end

  # ===========================================================================
  # Cap'n Proto
  # ===========================================================================

  describe "Cap'n Proto binary format" do
    def cap_field(name, ordinal, type, default_value = nil)
      Unibuf::Models::Capnproto::FieldDefinition.new(
        name: name,
        ordinal: ordinal,
        type: type,
        default_value: default_value,
      )
    end

    let(:all_primitives_schema) do
      Unibuf::Models::Capnproto::Schema.new(
        file_id: "0x1234",
        structs: [
          Unibuf::Models::Capnproto::StructDefinition.new(
            name: "Primitives",
            fields: [
              cap_field("i8", 0, "Int8"),
              cap_field("u8", 9, "UInt8"),
              cap_field("i16", 6, "Int16"),
              cap_field("u16", 15, "UInt16"),
              cap_field("i32", 10, "Int32"),
              cap_field("u32", 13, "UInt32"),
              cap_field("i64", 20, "Int64"),
              cap_field("u64", 21, "UInt64"),
              cap_field("f32", 16, "Float32"),
              cap_field("f64", 22, "Float64"),
              cap_field("flag", 128, "Bool"),
              cap_field("nothing", 0, "Void"),
            ],
          ),
        ],
      )
    end

    let(:primitives_data) do
      {
        i8: -8,
        u8: 200,
        i16: -16,
        u16: 60000,
        i32: -32,
        u32: 4294967295,
        i64: -64,
        u64: 18446744073709551615,
        f32: 3.5,
        f64: 2.5,
        flag: true,
        nothing: nil,
      }
    end

    it "serializes every primitive field to the same segments" do
      bytes = expect_tier_parity do
        Unibuf::Serializers::Capnproto::BinarySerializer.new(all_primitives_schema)
          .serialize(primitives_data, root_type: "Primitives")
      end

      expect(bytes.encoding).to eq(Encoding::BINARY)
    end

    it "parses every primitive field to the same values" do
      bytes = Unibuf::Serializers::Capnproto::BinarySerializer.new(all_primitives_schema)
        .serialize(primitives_data, root_type: "Primitives")

      parsed = expect_tier_parity do
        Unibuf::Parsers::Capnproto::BinaryParser.new(all_primitives_schema)
          .parse(bytes, root_type: "Primitives")
      end

      expect(parsed).to eq(
        i8: -8, u8: 200, i16: -16, u16: 60000, i32: -32, u32: 4294967295,
        i64: -64, u64: 18446744073709551615, f32: 3.5, f64: 2.5,
        flag: true, nothing: nil
      )
    end

    it "round-trips text, data, lists and nested structs" do
      phone = Unibuf::Models::Capnproto::StructDefinition.new(
        name: "Phone",
        fields: [cap_field("number", 0, "Text")],
      )
      person = Unibuf::Models::Capnproto::StructDefinition.new(
        name: "Person",
        fields: [
          cap_field("name", 0, "Text"),
          cap_field("blob", 1, "Data"),
          cap_field("scores", 2, { generic: "List", element_type: "UInt32" }),
          cap_field("phone", 3, "Phone"),
          cap_field("kind", 0, "Kind"),
        ],
      )
      schema = Unibuf::Models::Capnproto::Schema.new(
        file_id: "0x1234",
        structs: [person, phone],
        enums: [
          Unibuf::Models::Capnproto::EnumDefinition.new(
            name: "Kind",
            values: { "home" => 0, "work" => 1 },
          ),
        ],
      )
      data = {
        name: "Alice",
        blob: "\x01\x02\x03".b,
        scores: [1, 2, 3],
        phone: { number: "555" },
        kind: "work",
      }

      bytes = expect_tier_parity do
        Unibuf::Serializers::Capnproto::BinarySerializer.new(schema)
          .serialize(data, root_type: "Person")
      end
      parsed = expect_tier_parity do
        Unibuf::Parsers::Capnproto::BinaryParser.new(schema).parse(bytes, root_type: "Person")
      end

      expect(parsed[:name]).to eq("Alice")
      expect(parsed[:blob]).to eq("\x01\x02\x03".b)
      expect(parsed[:scores]).to eq([1, 2, 3])
      expect(parsed[:phone]).to eq(number: "555")
      expect(parsed[:kind]).to eq("work")
    end

    it "reads a null pointer as nil on both tiers" do
      schema = Unibuf::Models::Capnproto::Schema.new(
        file_id: "0x1234",
        structs: [
          Unibuf::Models::Capnproto::StructDefinition.new(
            name: "Test",
            fields: [cap_field("text", 0, "Text")],
          ),
        ],
      )
      data = [0].pack("L<") + [2].pack("L<") +
        [0 | (0 << 2) | (0 << 32) | (1 << 48)].pack("Q<") +
        [0].pack("Q<")

      parsed = expect_tier_parity do
        Unibuf::Parsers::Capnproto::BinaryParser.new(schema).parse(data, root_type: "Test")
      end

      expect(parsed).to eq(text: nil)
    end

    it "raises the same parse and serialization errors" do
      empty_schema = Unibuf::Models::Capnproto::Schema.new(file_id: "0x123", structs: [])
      parser = Unibuf::Parsers::Capnproto::BinaryParser.new(empty_schema)
      serializer = Unibuf::Serializers::Capnproto::BinarySerializer.new(empty_schema)

      # A struct pointer to a one-word struct, then the struct itself.
      struct_pointer = [0].pack("L<") + [2].pack("L<") +
        [0 | (0 << 2) | (1 << 32)].pack("Q<")
      expect_tier_parity_on_error do
        parser.parse(struct_pointer + [0].pack("Q<"), root_type: "NonExistent")
      end
      expect_tier_parity_on_error { serializer.serialize({}, root_type: "NonExistent") }
      expect_tier_parity_on_error { serializer.serialize({}) }

      list_pointer = [0].pack("L<") + [1].pack("L<") +
        [1 | (1 << 2) | (1 << 32) | (10 << 35)].pack("Q<")
      expect_tier_parity_on_error do
        Unibuf::Parsers::Capnproto::BinaryParser.new(all_primitives_schema)
          .parse(list_pointer, root_type: "Primitives")
      end
    end
  end

  # ===========================================================================
  # Validators
  # ===========================================================================

  describe "validators" do
    let(:schema) do
      Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Person",
            fields: [
              Unibuf::Models::FieldDefinition.new(name: "id", number: 1, type: "int32"),
              Unibuf::Models::FieldDefinition.new(name: "name", number: 2, type: "string"),
              Unibuf::Models::FieldDefinition.new(name: "nick", number: 3, type: "string",
                                                  label: "required"),
              Unibuf::Models::FieldDefinition.new(name: "pet", number: 4, type: "Pet"),
            ],
          ),
          Unibuf::Models::MessageDefinition.new(
            name: "Pet",
            fields: [Unibuf::Models::FieldDefinition.new(name: "legs", number: 1, type: "int32")],
          ),
        ],
      )
    end

    it "returns the same error list for a valid message" do
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "id", "value" => 1 },
          { "name" => "name", "value" => "Alice" },
          { "name" => "nick", "value" => "Al" },
        ],
      )

      errors = expect_tier_parity do
        Unibuf::Validators::SchemaValidator.new(schema).validate(message, "Person")
      end

      expect(errors).to eq([])
    end

    it "returns the same error list for unknown, mistyped and missing fields" do
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "bogus", "value" => 1 },
          { "name" => "id", "value" => "not a number" },
          { "name" => "pet", "value" => { "fields" => [{ "name" => "legs", "value" => "x" }] } },
        ],
      )

      errors = expect_tier_parity do
        Unibuf::Validators::SchemaValidator.new(schema).validate(message, "Person")
      end

      expect(errors).to include("Unknown field 'bogus' in message 'Person'")
      expect(errors).to include("Required field 'nick' missing in Person")
      expect(errors).to include("  pet.Invalid value for field 'legs': expected int32, got String")
    end

    it "reports an unknown message type identically" do
      message = Unibuf::Models::Message.new("fields" => [])

      errors = expect_tier_parity do
        Unibuf::Validators::SchemaValidator.new(schema).validate(message, "Nope")
      end

      expect(errors).to eq(["Unknown message type: Nope"])
    end

    it "validate! raises the same error" do
      message = Unibuf::Models::Message.new("fields" => [])

      error = expect_tier_parity_on_error do
        Unibuf::Validators::SchemaValidator.new(schema).validate!(message, "Person")
      end

      expect(error).to be_a(Unibuf::SchemaValidationError)
    end

    it "validates field types identically" do
      build = ->(value) { Unibuf::Models::Field.new(name: "f", value: value) }
      validate = ->(value, type) do
        Unibuf::Validators::TypeValidator.validate_field(build.call(value), type)
      end

      [[nil, :int32], [5, :int32], [5.5, :float], ["x", :string],
       [false, :bool]].each do |value, type|
        expect(expect_tier_parity { validate.call(value, type) }).to be true
      end

      %i[int32 int64 uint32 uint64 sint32 sint64 fixed32 fixed64 sfixed32
         sfixed64 float double string bytes bool].each do |type|
        expect_tier_parity_on_error { validate.call(Object.new, type) }
      end

      expect_tier_parity_on_error { validate.call(2**40, :int32) }
      expect_tier_parity_on_error { validate.call(-1, :uint32) }
      expect_tier_parity_on_error { validate.call(2**40, :uint32) }
      expect_tier_parity_on_error { validate.call(1, :nope) }
    end

    it "validates a whole message identically" do
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "id", "value" => "x" },
          { "name" => "unlisted", "value" => "y" },
          { "name" => "nick", "value" => 1 },
        ],
      )
      type_schema = { "id" => :int32, "nick" => :string }

      errors = expect_tier_parity do
        Unibuf::Validators::TypeValidator.validate_message(message, type_schema)
      end

      expect(errors).to eq(
        [
          "Field 'id' expected int32, got String",
          "Field 'nick' expected string, got Integer",
        ],
      )
    end
  end

  # ===========================================================================
  # The availability probe itself
  # ===========================================================================

  describe "Unibuf::Native" do
    it "is available on this engine and exposes the routed entry points" do
      # The pure-Ruby CI leg switches the engine off on purpose; every
      # other run must find it.
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)" if ENV["UNIBUF_PURE_RUBY"] == "1"

      expect(described_class).to be_available
      expect(Unibuf::Native::VERSION).to be_a(String)

      %i[parse_textproto parse_proto3_schema parse_flatbuffers_schema
         parse_capnproto_schema parse_binary serialize_binary parse_flatbuffers
         serialize_flatbuffers parse_capnproto serialize_capnproto validate_schema
         validate_field_type validate_message_types].each do |name|
        expect(described_class).to respond_to(name)
      end
    end

    it "flattens a message for the engine" do
      message = Unibuf::Models::Message.new(
        "fields" => [
          { "name" => "id", "value" => 1 },
          { "name" => "nested", "value" => { "fields" => [{ "name" => "id", "value" => 2 }] } },
        ],
      )

      flattened = Unibuf::NativeBridge.message_fields(message)

      expect(flattened).to eq(
        [
          ["id", 1, nil],
          ["nested", nil, [["id", 2, nil]]],
        ],
      )
    end

    it "flattens a proto3 schema for the engine" do
      schema = Unibuf::Models::Schema.new(
        messages: [
          Unibuf::Models::MessageDefinition.new(
            name: "Person",
            fields: [
              Unibuf::Models::FieldDefinition.new(name: "id", number: 1, type: "int32"),
              Unibuf::Models::FieldDefinition.new(
                name: "tags", number: 2, type: "map", key_type: "string", value_type: "int32",
              ),
            ],
          ),
        ],
      )

      descriptor = Unibuf::NativeBridge.proto3_schema(schema)

      expect(descriptor).to eq(
        "messages" => [
          {
            "name" => "Person",
            "fields" => [
              { "name" => "id", "number" => 1, "type" => "int32", "label" => nil, "map" => 0 },
              { "name" => "tags", "number" => 2, "type" => "map", "label" => nil, "map" => 1 },
            ],
          },
        ],
      )
    end

    it "flattens a FlatBuffers schema for the engine" do
      schema = Unibuf::Models::Flatbuffers::Schema.new(
        root_type: "Monster",
        tables: [
          Unibuf::Models::Flatbuffers::TableDefinition.new(
            name: "Monster",
            fields: [
              Unibuf::Models::Flatbuffers::FieldDefinition.new(name: "hp", type: "int"),
              Unibuf::Models::Flatbuffers::FieldDefinition.new(
                name: "tags", type: { vector: "string" },
              ),
            ],
          ),
        ],
        structs: [
          Unibuf::Models::Flatbuffers::StructDefinition.new(
            name: "Vec3",
            fields: [Unibuf::Models::Flatbuffers::FieldDefinition.new(name: "x", type: "float")],
          ),
        ],
        enums: [
          Unibuf::Models::Flatbuffers::EnumDefinition.new(
            name: "Color", type: "ubyte", values: { Red: 0 },
          ),
        ],
        unions: [
          Unibuf::Models::Flatbuffers::UnionDefinition.new(name: "Any"),
        ],
      )

      descriptor = Unibuf::NativeBridge.flatbuffers_schema(schema)

      expect(descriptor["root_type"]).to eq("Monster")
      expect(descriptor["tables"].first["fields"]).to eq(
        [
          { "name" => "hp", "type" => "int", "vector" => nil },
          { "name" => "tags", "type" => nil, "vector" => "string" },
        ],
      )
      expect(descriptor["structs"].first["name"]).to eq("Vec3")
      expect(descriptor["enums"].first["values"]).to eq("Red" => 0)
      expect(descriptor["unions"]).to eq(["Any"])
    end

    it "flattens a Cap'n Proto schema for the engine" do
      schema = Unibuf::Models::Capnproto::Schema.new(
        file_id: "0x1234",
        structs: [
          Unibuf::Models::Capnproto::StructDefinition.new(
            name: "Person",
            fields: [
              Unibuf::Models::Capnproto::FieldDefinition.new(
                name: "id", ordinal: 0, type: "UInt32", default_value: nil,
              ),
              Unibuf::Models::Capnproto::FieldDefinition.new(
                name: "phones",
                ordinal: 1,
                type: { generic: "List", element_type: "Text" },
              ),
            ],
          ),
        ],
        enums: [
          Unibuf::Models::Capnproto::EnumDefinition.new(
            name: "Kind", values: { home: 0 },
          ),
        ],
      )

      descriptor = Unibuf::NativeBridge.capnproto_schema(schema)

      expect(descriptor["structs"].first["fields"]).to eq(
        [
          {
            "name" => "id", "ordinal" => 0, "type" => "UInt32",
            "element_type" => nil, "default_value" => nil
          },
          {
            "name" => "phones", "ordinal" => 1, "type" => nil,
            "element_type" => "Text", "default_value" => nil
          },
        ],
      )
      expect(descriptor["enums"].first["values"]).to eq("home" => 0)
    end
  end
end
