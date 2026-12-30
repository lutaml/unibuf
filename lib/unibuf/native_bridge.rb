# frozen_string_literal: true

module Unibuf
  # Adapts the Ruby schema and message models to the flattened descriptors
  # the Rust engine (UNIBUF::Native) consumes, so the engine never touches
  # the models and the models never learn about the engine.
  #
  # Every descriptor mirrors the lookups the Ruby implementations perform
  # (`find_message`, `find_field_by_number`, `find_table`, `find_struct`,
  # `find_enum`), in declaration order, because "first match wins" is part
  # of the reference behaviour.
  module NativeBridge
    module_function

    # Convert a typed native value (Unibuf::Native::Field/Message/MapValue)
    # back to the plain Ruby Hash/Array shape the public models consume.
    # Typed accessors are used at the boundary; only `to_h` materializes
    # the legacy Hash shape.
    #
    # @param value [Object] a value returned by the native tier
    # @return [Object] the legacy Ruby value
    def native_value(value)
      case value
      when Array
        value.map { |item| native_value(item) }
      when Unibuf::Native::Field
        { "name" => value.name, "value" => native_value(value.value) }
      when Unibuf::Native::Message, Unibuf::Native::MapValue
        value.to_h
      else
        value
      end
    end

    # ===== Messages =====

    # Flatten a message for the engine: one `[name, value, nested]` triple
    # per field, where `nested` holds the nested triples when the field is
    # a message (`Field#message_field?`) and is `nil` otherwise.
    #
    # @param message [Models::Message] the message to flatten
    # @return [Array<Array>] the flattened field triples
    def message_fields(message)
      Array(message.fields).map do |field|
        if field.message_field?
          [field.name, nil, message_fields(field.as_message)]
        else
          [field.name, field.value, nil]
        end
      end
    end

    # ===== Protocol Buffers (proto3) =====

    # Flatten a proto3 schema (`Models::Schema`).
    #
    # @param schema [Models::Schema] the schema to flatten
    # @return [Hash] the engine descriptor
    def proto3_schema(schema)
      {
        "messages" => Array(schema.messages).map do |msg_def|
          {
            "name" => msg_def.name,
            "fields" => Array(msg_def.fields).map do |field_def|
              {
                "name" => field_def.name,
                "number" => field_def.number,
                "type" => field_def.type,
                "label" => field_def.label,
                "map" => field_def.map? ? 1 : 0,
              }
            end,
          }
        end,
      }
    end

    # ===== FlatBuffers =====

    # Flatten a FlatBuffers schema (`Models::Flatbuffers::Schema`).
    #
    # @param schema [Models::Flatbuffers::Schema] the schema to flatten
    # @return [Hash] the engine descriptor
    def flatbuffers_schema(schema)
      {
        "root_type" => schema.root_type,
        "tables" => flatbuffers_objects(schema.tables),
        "structs" => flatbuffers_objects(schema.structs),
        "enums" => Array(schema.enums).map do |enum_def|
          {
            "name" => enum_def.name,
            "type" => enum_def.type,
            "values" => string_keyed(enum_def.values),
          }
        end,
        "unions" => Array(schema.unions).map(&:name),
      }
    end

    # Flatten table/struct definitions (`Models::Flatbuffers::TableDefinition`,
    # `StructDefinition`).
    #
    # @param objects [Array<Object>] the definitions to flatten
    # @return [Array<Hash>] the engine descriptors
    def flatbuffers_objects(objects)
      Array(objects).map do |object|
        {
          "name" => object.name,
          "fields" => Array(object.fields).map do |field_def|
            {
              "name" => field_def.name,
              "type" => field_def.vector? ? nil : field_def.type,
              "vector" => field_def.vector? ? field_def.vector_element_type : nil,
            }
          end,
        }
      end
    end

    # ===== Cap'n Proto =====

    # Flatten a Cap'n Proto schema (`Models::Capnproto::Schema`). Nested
    # structs are deliberately NOT flattened: the reference resolves types
    # through `schema.find_struct`, which never looks inside
    # `nested_structs`.
    #
    # @param schema [Models::Capnproto::Schema] the schema to flatten
    # @return [Hash] the engine descriptor
    def capnproto_schema(schema)
      {
        "structs" => Array(schema.structs).map do |struct_def|
          {
            "name" => struct_def.name,
            "fields" => Array(struct_def.fields).map do |field_def|
              {
                "name" => field_def.name,
                "ordinal" => field_def.ordinal,
                "type" => field_def.type.is_a?(String) ? field_def.type : nil,
                "element_type" => field_def.list_type? ? field_def.element_type : nil,
                "default_value" => field_def.default_value,
              }
            end,
          }
        end,
        "enums" => Array(schema.enums).map do |enum_def|
          {
            "name" => enum_def.name,
            "values" => string_keyed(enum_def.values),
          }
        end,
      }
    end

    # ===== Parsed descriptors -> Ruby models =====

    # Build the public `Models::Message` from `Unibuf::Native.parse_textproto`.
    #
    # @param descriptor [Unibuf::Native::Message, Hash] the native result
    # @return [Models::Message]
    def build_textproto_message(descriptor)
      hash = descriptor.is_a?(Unibuf::Native::Message) ? native_value(descriptor) : descriptor
      Models::Message.new(hash)
    end

    # Build `Models::Schema` from `Unibuf::Native.parse_proto3_schema`.
    #
    # @param descriptor [Hash] the string-keyed native descriptor
    # @return [Models::Schema]
    def build_proto3_schema(descriptor)
      Models::Schema.new(
        syntax: descriptor["syntax"],
        package: descriptor["package"],
        imports: Array(descriptor["imports"]),
        messages: Array(descriptor["messages"]).map { |message| build_proto3_message(message) },
        enums: Array(descriptor["enums"]).map { |enum| build_proto3_enum(enum) },
      )
    end

    # @param descriptor [Hash] one message descriptor
    # @return [Models::MessageDefinition]
    def build_proto3_message(descriptor)
      Models::MessageDefinition.new(
        name: descriptor["name"],
        fields: Array(descriptor["fields"]).map do |field|
          Models::FieldDefinition.new(
            name: field["name"],
            type: field["type"],
            number: field["number"],
            label: field["label"],
            key_type: field["key_type"],
            value_type: field["value_type"],
          )
        end,
        nested_messages: Array(descriptor["nested_messages"]).map do |nested|
          build_proto3_message(nested)
        end,
        nested_enums: Array(descriptor["nested_enums"]).map do |enum|
          build_proto3_enum(enum)
        end,
      )
    end

    # @param descriptor [Hash] one enum descriptor
    # @return [Models::EnumDefinition]
    def build_proto3_enum(descriptor)
      Models::EnumDefinition.new(
        name: descriptor["name"],
        values: descriptor["values"] || {},
      )
    end

    # Build `Models::Flatbuffers::Schema` from
    # `Unibuf::Native.parse_flatbuffers_schema`.
    #
    # @param descriptor [Hash] the string-keyed native descriptor
    # @return [Models::Flatbuffers::Schema]
    def build_flatbuffers_schema(descriptor)
      Models::Flatbuffers::Schema.new(
        namespace: descriptor["namespace"],
        includes: Array(descriptor["includes"]),
        tables: Array(descriptor["tables"]).map do |table|
          build_flatbuffers_object(table, table: true)
        end,
        structs: Array(descriptor["structs"]).map do |struct|
          build_flatbuffers_object(struct, table: false)
        end,
        enums: Array(descriptor["enums"]).map { |enum| build_flatbuffers_enum(enum) },
        unions: Array(descriptor["unions"]).map { |union| build_flatbuffers_union(union) },
        root_type: descriptor["root_type"],
        file_identifier: descriptor["file_identifier"],
        file_extension: descriptor["file_extension"],
        attributes: Array(descriptor["attributes"]),
      )
    end

    # @param descriptor [Hash] one table/struct descriptor
    # @param table [Boolean] true for a table, false for a struct
    # @return [Models::Flatbuffers::TableDefinition,
    #   Models::Flatbuffers::StructDefinition]
    def build_flatbuffers_object(descriptor, table:)
      klass = table ? Models::Flatbuffers::TableDefinition : Models::Flatbuffers::StructDefinition
      klass.new(
        name: descriptor["name"],
        fields: Array(descriptor["fields"]).map do |field|
          Models::Flatbuffers::FieldDefinition.new(
            name: field["name"],
            type: field["type"],
            default_value: field["default_value"],
            metadata: field["metadata"] || {},
          )
        end,
        metadata: descriptor["metadata"] || {},
      )
    end

    # @param descriptor [Hash] one enum descriptor
    # @return [Models::Flatbuffers::EnumDefinition]
    def build_flatbuffers_enum(descriptor)
      Models::Flatbuffers::EnumDefinition.new(
        name: descriptor["name"],
        type: descriptor["type"],
        values: descriptor["values"] || {},
        metadata: descriptor["metadata"] || {},
      )
    end

    # @param descriptor [Hash] one union descriptor
    # @return [Models::Flatbuffers::UnionDefinition]
    def build_flatbuffers_union(descriptor)
      Models::Flatbuffers::UnionDefinition.new(
        name: descriptor["name"],
        types: Array(descriptor["types"]),
        metadata: descriptor["metadata"] || {},
      )
    end

    # Build `Models::Capnproto::Schema` from
    # `Unibuf::Native.parse_capnproto_schema`.
    #
    # @param descriptor [Hash] the string-keyed native descriptor
    # @return [Models::Capnproto::Schema]
    def build_capnproto_schema(descriptor)
      Models::Capnproto::Schema.new(
        file_id: descriptor["file_id"],
        usings: Array(descriptor["usings"]),
        structs: Array(descriptor["structs"]).map { |struct| build_capnproto_struct(struct) },
        enums: Array(descriptor["enums"]).map { |enum| build_capnproto_enum(enum) },
        interfaces: Array(descriptor["interfaces"]).map do |interface|
          build_capnproto_interface(interface)
        end,
        constants: Array(descriptor["constants"]),
      )
    end

    # @param descriptor [Hash] one struct descriptor
    # @return [Models::Capnproto::StructDefinition]
    def build_capnproto_struct(descriptor)
      Models::Capnproto::StructDefinition.new(
        name: descriptor["name"],
        fields: Array(descriptor["fields"]).map { |field| build_capnproto_field(field) },
        unions: Array(descriptor["unions"]).map do |union|
          Models::Capnproto::UnionDefinition.new(
            fields: Array(union["fields"]).map { |field| build_capnproto_field(field) },
          )
        end,
        groups: Array(descriptor["groups"]).map do |group|
          {
            name: group["name"],
            ordinal: group["ordinal"],
            # The reference stores FieldDefinition#to_h hashes here.
            fields: Array(group["fields"]).map { |field| build_capnproto_field(field).to_h },
          }
        end,
        nested_structs: Array(descriptor["nested_structs"]).map do |nested|
          build_capnproto_struct(nested)
        end,
        nested_enums: Array(descriptor["nested_enums"]).map do |nested|
          build_capnproto_enum(nested)
        end,
        nested_interfaces: Array(descriptor["nested_interfaces"]).map do |nested|
          build_capnproto_interface(nested)
        end,
        annotations: Array(descriptor["annotations"]),
      )
    end

    # @param descriptor [Hash] one field descriptor
    # @return [Models::Capnproto::FieldDefinition]
    def build_capnproto_field(descriptor)
      Models::Capnproto::FieldDefinition.new(
        name: descriptor["name"],
        ordinal: descriptor["ordinal"],
        type: descriptor["type"],
        default_value: descriptor["default_value"],
      )
    end

    # @param descriptor [Hash] one enum descriptor
    # @return [Models::Capnproto::EnumDefinition]
    def build_capnproto_enum(descriptor)
      Models::Capnproto::EnumDefinition.new(
        name: descriptor["name"],
        values: descriptor["values"] || {},
        annotations: Array(descriptor["annotations"]),
      )
    end

    # @param descriptor [Hash] one interface descriptor
    # @return [Models::Capnproto::InterfaceDefinition]
    def build_capnproto_interface(descriptor)
      Models::Capnproto::InterfaceDefinition.new(
        name: descriptor["name"],
        methods: Array(descriptor["methods"]).map do |method|
          Models::Capnproto::MethodDefinition.new(
            name: method["name"],
            ordinal: method["ordinal"],
            params: Array(method["params"]),
            results: Array(method["results"]),
          )
        end,
        annotations: Array(descriptor["annotations"]),
      )
    end

    # Re-key a Hash with String keys, whatever the schema parser produced.
    #
    # @param hash [Hash] the Hash to re-key
    # @return [Hash] the String-keyed copy
    def string_keyed(hash)
      hash.each_with_object({}) { |(key, value), out| out[key.to_s] = value }
    end
  end
end
