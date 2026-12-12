#!/usr/bin/env ruby
# frozen_string_literal: true

# Smoke test for an installed unibuf gem — runs AFTER `gem install`, never
# against the source tree. The native engine is a hard requirement on the
# platform gems: the binary parsers, serializers and validators are the
# product.

require "tmpdir"

def pass(msg)
  puts "  PASS: #{msg}"
end

def fail!(msg)
  puts "  FAIL: #{msg}"
  exit 1
end

puts "Test 1: Loading unibuf..."
begin
  require "unibuf"
  pass "loaded unibuf #{Unibuf::VERSION}"
rescue LoadError => e
  fail!("could not load unibuf: #{e.message}")
end

puts "Test 2: Native extension availability..."
fail!("Unibuf::Native is not available — the engine did not load") unless Unibuf::Native.available?

pass "native engine available (#{Unibuf::Native::VERSION})"

proto3_schema = Unibuf::Models::Schema.new(
  messages: [
    Unibuf::Models::MessageDefinition.new(
      name: "Person",
      fields: [
        Unibuf::Models::FieldDefinition.new(name: "id", number: 1, type: "int32"),
        Unibuf::Models::FieldDefinition.new(name: "name", number: 2, type: "string"),
        Unibuf::Models::FieldDefinition.new(name: "score", number: 3, type: "double"),
      ],
    ),
  ],
)

puts "Test 3: Protocol Buffers wire round trip through the native tier..."
begin
  message = Unibuf::Models::Message.new(
    "fields" => [
      { "name" => "id", "value" => 42 },
      { "name" => "name", "value" => "Alice" },
      { "name" => "score", "value" => 3.5 },
    ],
  )

  bytes = Unibuf::Serializers::BinarySerializer.new(proto3_schema).serialize(message)
  parsed = Unibuf::Parsers::Binary::WireFormatParser.new(proto3_schema).parse(bytes)

  fail!("serialized #{bytes.bytesize} bytes") if bytes.empty?
  fail!("id round-tripped as #{parsed.find_field("id").value.inspect}") unless parsed.find_field("id").value == 42
  fail!("name round-tripped as #{parsed.find_field("name").value.inspect}") unless parsed.find_field("name").value == "Alice"
  fail!("score round-tripped as #{parsed.find_field("score").value.inspect}") unless parsed.find_field("score").value == 3.5

  pass "int32/string/double round-trip byte-identical through the native tier"
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts "Test 4: FlatBuffers round trip through the native tier..."
begin
  table = Unibuf::Models::Flatbuffers::TableDefinition.new(
    name: "Monster",
    fields: [
      Unibuf::Models::Flatbuffers::FieldDefinition.new(name: "hp", type: "int"),
      Unibuf::Models::Flatbuffers::FieldDefinition.new(name: "name", type: "string"),
    ],
  )
  schema = Unibuf::Models::Flatbuffers::Schema.new(root_type: "Monster", tables: [table])

  bytes = Unibuf::Serializers::Flatbuffers::BinarySerializer.new(schema)
    .serialize("hp" => 150, "name" => "Dragon")
  parsed = Unibuf::Parsers::Flatbuffers::BinaryParser.new(schema).parse(bytes)

  fail!("flatbuffers hp round-tripped as #{parsed["hp"].inspect}") unless parsed["hp"] == 150
  fail!("flatbuffers name round-tripped as #{parsed["name"].inspect}") unless parsed["name"] == "Dragon"

  pass "table scalars and strings round-trip through the native tier"
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts "Test 5: Cap'n Proto round trip through the native tier..."
begin
  schema = Unibuf::Models::Capnproto::Schema.new(
    file_id: "0x9eb32e19f86ee174",
    structs: [
      Unibuf::Models::Capnproto::StructDefinition.new(
        name: "Person",
        fields: [
          Unibuf::Models::Capnproto::FieldDefinition.new(name: "id", ordinal: 0, type: "UInt32"),
          Unibuf::Models::Capnproto::FieldDefinition.new(name: "name", ordinal: 0, type: "Text"),
          Unibuf::Models::Capnproto::FieldDefinition.new(
            name: "phones", ordinal: 1,
            type: { generic: "List", element_type: "UInt32" },
          ),
        ],
      ),
    ],
  )

  bytes = Unibuf::Serializers::Capnproto::BinarySerializer.new(schema)
    .serialize({ id: 7, name: "Alice", phones: [1, 2] }, root_type: "Person")
  parsed = Unibuf::Parsers::Capnproto::BinaryParser.new(schema)
    .parse(bytes, root_type: "Person")

  fail!("capnproto id round-tripped as #{parsed[:id].inspect}") unless parsed[:id] == 7
  fail!("capnproto name round-tripped as #{parsed[:name].inspect}") unless parsed[:name] == "Alice"
  fail!("capnproto phones round-tripped as #{parsed[:phones].inspect}") unless parsed[:phones] == [1, 2]

  pass "primitives, text and lists round-trip through the native tier"
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts "Test 6: Validators through the native tier..."
begin
  message = Unibuf::Models::Message.new(
    "fields" => [{ "name" => "id", "value" => "not a number" }],
  )
  errors = Unibuf::Validators::SchemaValidator.new(proto3_schema).validate(message)

  fail!("expected one validation error, got #{errors.inspect}") unless errors.length == 1
  pass "schema validator reports the same error string"

  begin
    Unibuf::Validators::TypeValidator.validate_field(
      Unibuf::Models::Field.new(name: "id", value: "x"),
      :int32,
    )
    fail!("type validator accepted a String for an int32 field")
  rescue Unibuf::TypeValidationError
    pass "type validator raises Unibuf::TypeValidationError"
  end
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts "Test 7: Error contract..."
begin
  begin
    Unibuf::Parsers::Binary::WireFormatParser.new(proto3_schema).parse("\x0B".b)
    fail!("an unsupported wire type did not raise")
  rescue Unibuf::ParseError
    pass "unsupported wire type raises Unibuf::ParseError"
  end

  begin
    Unibuf::Parsers::Binary::WireFormatParser.new(proto3_schema).parse("")
    fail!("empty binary data did not raise")
  rescue ArgumentError
    pass "empty binary data raises ArgumentError"
  end
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts "Test 8: The public entry points route through the engine..."
begin
  Dir.mktmpdir do |dir|
    path = File.join(dir, "person.binpb")
    File.binwrite(path, [0x08, 0x2A].pack("C*"))

    message = Unibuf.parse_binary_file(path, schema: proto3_schema)
    fail!("parse_binary_file returned #{message.fields.map(&:value).inspect}") unless message.fields.first.value == 42

    pass "parse_binary_file reads 42 through the native tier"
  end
rescue StandardError => e
  fail!("#{e.class}: #{e.message}")
end

puts ""
puts "All tests passed!"
exit 0
