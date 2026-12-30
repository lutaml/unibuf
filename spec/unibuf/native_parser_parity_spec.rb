# frozen_string_literal: true

require "spec_helper"
require "parslet"
require "tempfile"

# Parser tier parity: the textproto parser and the three schema parsers
# are exercised twice (Rust engine, then pure Ruby with the engine
# switched off) and the resulting Ruby models are asserted identical.
RSpec.describe Unibuf::Native do
  def normalize(value)
    case value
    when Unibuf::Models::Message
      value.fields.map { |field| [field.name, normalize(field.value)] }
    when Unibuf::Models::Schema, Unibuf::Models::Flatbuffers::Schema,
         Unibuf::Models::Capnproto::Schema
      normalize(value.to_h)
    when Hash
      value.map { |key, item| [key, normalize(item)] }
    when Array
      value.map { |item| normalize(item) }
    when String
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

  def with_tempfile(extension, content)
    Tempfile.create(["unibuf", extension]) do |file|
      file.write(content)
      file.flush
      yield file.path
    end
  end

  def capture_error
    yield
    nil
  rescue StandardError => e
    e
  end

  let(:capnp_person_content) do
    <<~CAPNP
      @0xabcdef0123456789;
      using Foo = import "foo.capnp";

      const maxSize :UInt32 = 100;
      const ratio :Float64 = 1.5;
      const flag :Bool = true;
      const greeting :Text = "hi";
      const alias :Int32 = OTHER;

      $ann struct Person {
        id @0 :UInt32;
        name @1 :Text = "anon";
        scores @2 :List(UInt32);
        nested_list @3 :List(List(Text));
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

      $a $b(1) enum Color {
        red @0;
        green @1;
      }

      $tag("v1") interface Service {
        ping @0 (message :Text);
        add @1 (a :Int32, b :Int32) -> (result :Int32);
      }
    CAPNP
  end

  let(:capnp_file_content) do
    <<~CAPNP
      @0xabcdef0123456789;
      using Foo = import "foo.capnp";

      const maxSize :UInt32 = 100;
      const ratio :Float64 = 1.5;
      const flag :Bool = true;
      const greeting :Text = "hi";
      const alias :Int32 = OTHER;

      $a $b(1) enum Color {
        red @0;
        green @1;
      }

      $tag("v1") interface Service {
        ping @0 (message :Text);
        add @1 (a :Int32, b :Int32) -> (result :Int32);
      }
    CAPNP
  end

  textproto_edges = [
    "name: \"test\"",
    "a: 1 b: 2; c: 3,",
    "nested { x: 1 y { z: \"deep\" } }",
    "angle: <a: 1 b: [2, 3]>",
    "list: [1, 2, 3] names: [\"a\", \"b\"] single: [42] empty: []",
    "msgs: [{id: 1}, {id: 2}] one: [{id: 3}]",
    "neg: -42 spaced: - 7 hex: 0x10 oct: 010 dec: 42",
    "floats: 3.14 f: 1.5f exp: 1e3 dot: .5 trail: 1.",
    "concat: \"line one\" \"line two\" mid: \"a\" # comment\n \"b\"",
    "escaping: \"a\\nb\\tc\\\\d\\\"e\\'f\" single: 'it\\'s ok'",
    "bools: true t: T no: false f: F",
    "ident: SANS_SERIF enum_val: MY_VALUE",
    "empty_msg: {} empty_angle: <> with_comment: 5 // trailing\n after: 6",
  ].freeze

  textproto_edges.each_with_index do |content, index|
    it "parses textproto edge case #{index} identically on both tiers" do
      expect_tier_parity { Unibuf.parse_textproto(content) }
    end
  end

  it "parses every Google Fonts fixture identically on both tiers" do
    fixtures = Dir.glob(File.expand_path("../fixtures/google_fonts/*.pb", __dir__))
    expect(fixtures).not_to be_empty

    fixtures.each do |path|
      content = File.read(path)
      expect_tier_parity { Unibuf.parse_textproto(content) }
    end
  end

  it "parses the proto3 fixture identically on both tiers" do
    path = File.expand_path("../fixtures/metadata.proto", __dir__)
    expect_tier_parity { Unibuf.parse_schema(path) }
  end

  it "parses synthetic proto3 schemas identically on both tiers" do
    content = <<~PROTO
      syntax = "proto3";
      package acme.widgets;
      import "common.proto";
      import "extra.proto";

      message Outer {
        message Inner {
          int32 count = 1;
          string label = 2;
        }

        string name = 1;
        repeated Inner items = 2;
        repeated string tags = 3;
        map<string, int32> counts = 4;
        map<string, Inner> nested_map = 5;
        bool active = 6;
        float ratio = 7;
        double weight = 8;
        bytes payload = 9;
      }

      enum Color { RED = 0;GREEN = 1;BLUE = 2; }
      message Empty {}
    PROTO

    with_tempfile(".proto", content) do |path|
      schema = expect_tier_parity { Unibuf.parse_schema(path) }
      expect(schema.package).to eq("acme.widgets")
      expect(schema.find_message("Outer").find_field("counts").map?).to be(true)
      expect(schema.find_message("Outer").find_field("items").repeated?).to be(true)
      expect(schema.find_enum("Color").find_value_by_name("GREEN")).to eq(1)
    end
  end

  it "parses FlatBuffers schemas identically on both tiers" do
    content = <<~FBS
      namespace Game.Sample;
      include "base.fbs";
      attribute "priority";

      enum Color : ubyte (bit_flags) { Red = 0, Green, Blue = 2 }
      union Equipment (id: 7) { Weapon, Armor }
      struct Vec3 (force_align: 8) { x: float; y: float; z: double; }
      table Simple (id: 2) { value: int; }

      table Monster (id: 1, deprecated, tag: custom, doc: "hi") {
        name: string;
        label: string = "none";
        hp: int = 100 (deprecated);
        run_speed: float = 3.5;
        friendly: bool = false;
        ratio: double = 1.25;
        inventory: [ubyte];
        names: [string];
        color: Color = Red;
        equipment: Equipment;
        pos: Vec3;
        tagged: int (id: 9, deprecated);
      }

      root_type Monster;
      file_identifier "MONS";
      file_extension "dat";
    FBS

    with_tempfile(".fbs", content) do |path|
      schema = expect_tier_parity { Unibuf.parse_flatbuffers_schema(path) }
      expect(schema.namespace).to eq("Game.Sample")
      expect(schema.find_table("Monster").get_metadata(:id)).to eq(1)
      expect(schema.find_table("Monster").find_field("hp").default_value).to eq(100)
      expect(schema.find_table("Monster").find_field("inventory").vector_element_type).to eq("ubyte")
      expect(schema.find_enum("Color").values).to eq("Red" => 0, "Green" => 1, "Blue" => 2)
      expect(schema.find_union("Equipment").types).to eq(%w[Weapon Armor])
    end
  end

  it "parses single-segment FlatBuffers namespaces and metadata identically" do
    content = "namespace Foo; table T (id: 3) { a: int (deprecated); }"
    with_tempfile(".fbs", content) do |path|
      schema = expect_tier_parity { Unibuf.parse_flatbuffers_schema(path) }
      expect(schema.namespace).to eq("Foo")
      expect(schema.find_table("T").get_metadata(:id)).to eq(3)
    end
  end

  it "parses the Cap'n Proto fixture identically on both tiers" do
    path = File.expand_path("../fixtures/addressbook.capnp", __dir__)
    schema = expect_tier_parity { Unibuf.parse_capnproto_schema(path) }

    expect(schema.file_id).to eq("0x9eb32e19f86ee174")
    expect(schema.find_struct("Person").nested_structs.first.nested_enums.first.name).to eq("Type")
  end

  it "parses synthetic Cap'n Proto schemas identically on both tiers" do
    with_tempfile(".capnp", capnp_person_content) do |path|
      person = expect_tier_parity { Unibuf.parse_capnproto_schema(path) }.find_struct("Person")

      expect(person.fields.first.type).to eq("UInt32")
      expect(person.find_field("scores").type)
        .to eq(generic: "List", element_type: "UInt32")
      expect(person.unions.first.field_names).to eq(%w[text number])
      expect(person.groups.first[:fields].first[:ordinal]).to eq(0)
      expect(person.nested_structs.first.nested_enums.first.values)
        .to eq("mobile" => 0, "home" => 1)
      expect(person.annotations).to eq([{ name: "ann", value: true }])
    end
  end

  it "parses synthetic Cap'n Proto file-level constructs identically on both tiers" do
    with_tempfile(".capnp", capnp_file_content) do |path|
      schema = expect_tier_parity { Unibuf.parse_capnproto_schema(path) }

      expect(schema.usings.first[:alias]).to eq("Foo")
      expect(schema.constants.map { |constant| constant[:name] })
        .to eq(%w[maxSize ratio flag greeting alias])
      expect(schema.find_enum("Color").annotations)
        .to eq([{ name: "a", value: true }, { name: "b", value: 1 }])
      service = schema.find_interface("Service")
      expect(service.annotations).to eq([{ name: "tag", value: "v1" }])
      expect(service.methods.first.params).to eq([{ name: "message", type: "Text" }])
      expect(service.methods.last.results).to eq([{ name: "result", type: "Int32" }])
    end
  end

  it "falls back to the Parslet parser's error for malformed textproto" do
    native = capture_error { Unibuf.parse_textproto("name: ") }
    ruby = with_pure_ruby_tier { capture_error { Unibuf.parse_textproto("name: ") } }

    expect(native).to be_a(Unibuf::ParseError)
    expect(ruby.class).to eq(native.class)
    expect(ruby.message).to eq(native.message)
  end

  it "falls back to the Parslet parser's error for malformed schemas" do
    with_tempfile(".proto", "syntax = \"proto3\";\nmessage {") do |path|
      error = capture_error { Unibuf.parse_schema(path) }
      expect(error).to be_a(Parslet::ParseFailed)
    end
  end

  describe "parser entry points" do
    it "exposes the parser module functions" do
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)" if ENV["UNIBUF_PURE_RUBY"] == "1"

      expect(described_class).to be_available
      %i[parse_textproto parse_proto3_schema parse_flatbuffers_schema
         parse_capnproto_schema].each do |name|
        expect(described_class).to respond_to(name)
      end
    end

    it "returns a typed Message from parse_textproto" do
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)" if ENV["UNIBUF_PURE_RUBY"] == "1"

      message = described_class.parse_textproto('name: "ok" nested { id: 7 }')
      expect(message).to be_a(described_class::Message)
      expect(message.find_field("name").value).to eq("ok")
      expect(message.find_field("nested").value.find_field("id").value).to eq(7)
    end

    it "returns descriptors from the schema parsers" do
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)" if ENV["UNIBUF_PURE_RUBY"] == "1"

      proto = described_class.parse_proto3_schema(
        "syntax = \"proto3\"; message M { string a = 1; }",
      )
      expect(proto["messages"].first["name"]).to eq("M")

      fbs = described_class.parse_flatbuffers_schema(
        "table T { a: int = 1; } root_type T;",
      )
      expect(fbs["root_type"]).to eq("T")

      capnp = described_class.parse_capnproto_schema(
        "@0x123; struct S { a @0 :Text; }",
      )
      expect(capnp["file_id"]).to eq("0x123")
    end

    it "raises Unibuf::ParseError directly on invalid input" do
      skip "the Rust engine is switched off (UNIBUF_PURE_RUBY=1)" if ENV["UNIBUF_PURE_RUBY"] == "1"

      expect { described_class.parse_textproto("name: ") }
        .to raise_error(Unibuf::ParseError)
      expect { described_class.parse_proto3_schema("message {") }
        .to raise_error(Unibuf::ParseError)
      expect { described_class.parse_flatbuffers_schema("table {") }
        .to raise_error(Unibuf::ParseError)
      expect { described_class.parse_capnproto_schema("struct {") }
        .to raise_error(Unibuf::ParseError)
    end
  end
end
