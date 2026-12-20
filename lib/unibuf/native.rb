# frozen_string_literal: true

module Unibuf
  # The Rust engine tier: the gem's own native extension
  # (ext/unibuf_native, built by rb-sys at install — or precompiled in
  # the platform gems). When present, the binary parsers, serializers
  # and validators route through UNIBUF::Native at native speed; when
  # absent (non-CRuby engines, UNIBUF_PURE_RUBY=1, or a skipped build),
  # everything falls back to the pure-Ruby implementations
  # transparently, with identical results.
  #
  # The magnus extension defines the Unibuf::Native module itself —
  # this file only REOPENS it for the availability probe, so load order
  # never matters.
  module Native
    class << self
      # Whether the Rust engine is loaded and usable. Probed once.
      # UNIBUF_PURE_RUBY=1 forces the pure-Ruby tier at runtime, exactly
      # as the build-time gate skips the extension.
      def available?
        return false if ENV["UNIBUF_PURE_RUBY"] == "1"
        return @available unless @available.nil?

        @available = begin
          # Cross-built platform gems stage one binary per Ruby ABI
          # (lib/unibuf/<major>.<minor>/unibuf_native.so); source
          # installs compile a single binary directly under lib/unibuf/.
          begin
            abi = RUBY_VERSION.split(".")[0, 2].join(".")
            require_relative "#{abi}/unibuf_native"
          rescue LoadError
            require_relative "unibuf_native"
          end
          defined?(Unibuf::Native::VERSION) ? true : false
        rescue LoadError
          false
        end
      end
    end
  end
end

# Surface the native entry points as soon as Unibuf::Native is referenced:
# require "unibuf" only autoloads this file, and callers expect
# Unibuf::Native.parse_binary (etc.) to be available without first calling
# available?.
Unibuf::Native.available?
