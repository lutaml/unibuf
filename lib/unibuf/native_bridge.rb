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

    # Re-key a Hash with String keys, whatever the schema parser produced.
    #
    # @param hash [Hash] the Hash to re-key
    # @return [Hash] the String-keyed copy
    def string_keyed(hash)
      hash.each_with_object({}) { |(key, value), out| out[key.to_s] = value }
    end
  end
end
