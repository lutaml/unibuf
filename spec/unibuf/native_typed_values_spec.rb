# frozen_string_literal: true

require_relative "../spec_helper"
require_relative "../../lib/unibuf/serializers/binary_serializer"
require_relative "../../lib/unibuf/serializers/flatbuffers/binary_serializer"
require_relative "../../lib/unibuf/serializers/capnproto/binary_serializer"

RSpec.describe Unibuf::Native do
  def int32_field(name, number)
    Unibuf::Models::FieldDefinition.new(name: name, number: number, type: "int32")
  end

  def string_field(name, number)
    Unibuf::Models::FieldDefinition.new(name: name, number: number, type: "string")
  end

  def fb_field(name, type)
    Unibuf::Models::Flatbuffers::FieldDefinition.new(name: name, type: type)
  end

  def cap_field(name, ordinal, type)
    Unibuf::Models::Capnproto::FieldDefinition.new(name: name, ordinal: ordinal, type: type)
  end

  before do
    unless described_class.available?
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)"
    end
  end

  def nested_proto_bytes
    inner = Unibuf::Models::MessageDefinition.new(
      name: "Inner",
      fields: [int32_field("id", 1), string_field("label", 2)],
    )
    outer = Unibuf::Models::MessageDefinition.new(
      name: "Outer",
      fields: [
        Unibuf::Models::FieldDefinition.new(name: "nested", number: 1, type: "Inner"),
        int32_field("count", 2),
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
        { "name" => "count", "value" => 3 },
      ],
    )
    [schema, Unibuf::Serializers::BinarySerializer.new(schema)
      .serialize(message, message_type: "Outer")]
  end

  def flatbuffers_bytes
    schema = Unibuf::Models::Flatbuffers::Schema.new(
      root_type: "Monster",
      tables: [
        Unibuf::Models::Flatbuffers::TableDefinition.new(
          name: "Monster",
          fields: [fb_field("hp", "int"), fb_field("name", "string")],
        ),
      ],
    )
    [schema, Unibuf::Serializers::Flatbuffers::BinarySerializer.new(schema)
      .serialize("hp" => 150, "name" => "Orc")]
  end

  def capnproto_fixture
    phone = Unibuf::Models::Capnproto::StructDefinition.new(
      name: "Phone",
      fields: [cap_field("number", 0, "Text")],
    )
    person = Unibuf::Models::Capnproto::StructDefinition.new(
      name: "Person",
      fields: [
        cap_field("name", 0, "Text"),
        cap_field("scores", 1, { generic: "List", element_type: "UInt32" }),
        cap_field("phone", 2, "Phone"),
      ],
    )
    schema = Unibuf::Models::Capnproto::Schema.new(
      file_id: "0x1234", structs: [person, phone],
    )
    data = { name: "Alice", scores: [1, 2, 3], phone: { number: "555" } }
    bytes = Unibuf::Serializers::Capnproto::BinarySerializer.new(schema)
      .serialize(data, root_type: "Person")
    [schema, bytes]
  end

  it "returns typed Field and Message trees from parse_binary" do
    schema, bytes = nested_proto_bytes
    fields = described_class.parse_binary(
      bytes, Unibuf::NativeBridge.proto3_schema(schema), "Outer"
    )

    expect(fields).to all(be_a(described_class::Field))
    nested = fields.find { |field| field.name == "nested" }
    expect(nested.message?).to be(true)
    expect(nested.value).to be_a(described_class::Message)
    expect(nested.value.field_names).to eq(%w[id label])
    expect(nested.value.find_field("id").value).to eq(7)
    expect(nested.value.find_field(:missing)).to be_nil
    expect(nested.value.length).to eq(2)
  end

  it "keeps legacy hash shapes and equality on typed fields and messages" do
    schema, bytes = nested_proto_bytes
    fields = described_class.parse_binary(
      bytes, Unibuf::NativeBridge.proto3_schema(schema), "Outer"
    )
    nested = fields.find { |field| field.name == "nested" }

    expect(nested.value.to_h).to eq(
      "fields" => [
        { "name" => "id", "value" => 7 },
        { "name" => "label", "value" => "seven" },
      ],
    )
    count = fields.find { |field| field.name == "count" }
    expect(count.scalar?).to be(true)
    expect(count.to_h).to eq("name" => "count", "value" => 3)
    repeated = described_class.parse_binary(
      bytes, Unibuf::NativeBridge.proto3_schema(schema), "Outer"
    )
    expect(repeated).to eq(fields)
    expect(nested.value.inspect).to include("Unibuf::Native::Message")
    expect(count.inspect).to include("Unibuf::Native::Field")
  end

  it "returns typed MapValue trees from parse_flatbuffers" do
    schema, bytes = flatbuffers_bytes
    parsed = described_class.parse_flatbuffers(
      bytes, Unibuf::NativeBridge.flatbuffers_schema(schema)
    )

    expect(parsed).to be_a(described_class::MapValue)
    expect(parsed.keys).to eq(%w[hp name])
    expect(parsed.values).to eq([150, "Orc"])
    expect(parsed.length).to eq(2)
    expect(parsed.empty?).to be(false)
    expect(parsed.key?("name")).to be(true)
    expect(parsed.key?(:name)).to be(false)
    expect(parsed.to_h).to eq("hp" => 150, "name" => "Orc")
  end

  it "exposes typed MapValue lookups and dynamic readers" do
    schema, bytes = flatbuffers_bytes
    parsed = described_class.parse_flatbuffers(
      bytes, Unibuf::NativeBridge.flatbuffers_schema(schema)
    )

    expect(parsed.get("name")).to eq("Orc")
    expect(parsed["hp"]).to eq(150)
    expect(parsed.name).to eq("Orc")
    expect(parsed).to respond_to(:name)
    expect(parsed).not_to respond_to(:missing)
    expect { parsed.missing }.to raise_error(NoMethodError)
  end

  it "exposes typed MapValue entries and inspect" do
    schema, bytes = flatbuffers_bytes
    parsed = described_class.parse_flatbuffers(
      bytes, Unibuf::NativeBridge.flatbuffers_schema(schema)
    )

    entries = parsed.entries
    expect(entries).to all(be_a(described_class::MapEntry))
    expect(entries.map(&:key)).to eq(%w[hp name])
    expect(entries.find { |entry| entry.key == "name" }.value).to eq("Orc")
    expect(parsed.inspect).to include("Unibuf::Native::MapValue")
  end

  it "returns recursively typed MapValue trees from parse_capnproto" do
    schema, bytes = capnproto_fixture
    parsed = described_class.parse_capnproto(
      bytes, Unibuf::NativeBridge.capnproto_schema(schema), "Person"
    )

    expect(parsed).to be_a(described_class::MapValue)
    expect(parsed.keys).to eq(%i[name scores phone])
    expect(parsed.name).to eq("Alice")
    expect(parsed[:scores]).to eq([1, 2, 3])
    expect(parsed.phone).to be_a(described_class::MapValue)
    expect(parsed.phone.number).to eq("555")
    expect(parsed.to_h).to eq(
      name: "Alice", scores: [1, 2, 3], phone: { number: "555" },
    )
  end

  it "loads the native entry points when Unibuf::Native is first referenced" do
    lib = File.expand_path("../../lib", __dir__)
    script = 'require "unibuf"; print Unibuf::Native.respond_to?(:parse_binary)'
    output = IO.popen([RbConfig.ruby, "-I#{lib}", "-e", script], &:read)

    expect(output).to eq("true")
  end

  it "keeps the public parser wrapper on the legacy Hash shape" do
    schema, bytes = capnproto_fixture
    parsed = Unibuf::Parsers::Capnproto::BinaryParser.new(schema)
      .parse(bytes, root_type: "Person")

    expect(parsed).to eq(
      name: "Alice", scores: [1, 2, 3], phone: { number: "555" },
    )
  end
end
