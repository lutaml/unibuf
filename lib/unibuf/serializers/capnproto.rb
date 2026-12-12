# frozen_string_literal: true

module Unibuf
  module Serializers
    # Cap'n Proto binary serialization
    module Capnproto
      autoload :BinarySerializer,
               "unibuf/serializers/capnproto/binary_serializer"
      autoload :ListWriter, "unibuf/serializers/capnproto/list_writer"
      autoload :PointerEncoder, "unibuf/serializers/capnproto/pointer_encoder"
      autoload :SegmentBuilder, "unibuf/serializers/capnproto/segment_builder"
      autoload :StructWriter, "unibuf/serializers/capnproto/struct_writer"
    end
  end
end
