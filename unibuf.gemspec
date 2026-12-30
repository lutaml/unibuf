# frozen_string_literal: true

require_relative "lib/unibuf/version"

Gem::Specification.new do |spec|
  spec.name = "unibuf"
  spec.version = Unibuf::VERSION
  spec.authors = ["Ribose Inc."]
  spec.email = ["ronald.tse@ribose.com"]

  spec.summary = "Universal Protocol Buffer & FlatBuffer Parser, accelerated by a Rust native extension"
  spec.description = <<~DESC
    Unibuf parses Protocol Buffers (textproto and binary wire format),
    FlatBuffers and Cap'n Proto, with rich domain models. On CRuby the
    textproto parser, the proto3/FlatBuffers/Cap'n Proto schema parsers,
    and the binary parsers, serializers and validators run on a Rust native
    extension (precompiled per platform, or compiled at install via rb-sys);
    every other engine — and UNIBUF_PURE_RUBY=1 — falls back to the
    pure-Ruby implementations.
  DESC
  spec.homepage = "https://github.com/lutaml/unibuf"
  spec.required_ruby_version = ">= 3.1.0"
  spec.license = "MIT"

  spec.metadata["homepage_uri"] = spec.homepage
  spec.metadata["source_code_uri"] = "https://github.com/lutaml/unibuf"
  spec.metadata["changelog_uri"] = "https://github.com/lutaml/unibuf/blob/main/CHANGELOG.md"
  spec.metadata["rubygems_mfa_required"] = "true"

  # The Rust extension (rb-sys/magnus) defines Unibuf::Native.
  spec.extensions = ["ext/unibuf_native/extconf.rb"]

  # Specify which files should be added to the gem when it is released.
  # `.cargo/config.toml` is listed explicitly: Dir.glob skips dotfiles, and
  # the extension's config carries the Windows mswin bindgen workaround the
  # source install needs.
  spec.files = Dir.glob("{lib,exe,ext}/**/*") + %w[
    README.adoc
    Cargo.toml
    Cargo.lock
    ext/unibuf_native/.cargo/config.toml
    .cargo/config.toml
  ]
  spec.files.reject! { |f| File.directory?(f) }
  spec.files.reject! { |f| f.include?("/target/") || f.start_with?("target/") }
  # The vendored magnus fork (kept in the repo only for the historical
  # ext/vendor/magnus record) never ships; the gem builds against crates.io.
  spec.files.reject! { |f| f.start_with?("ext/vendor/") }
  # Compiled artifacts never ship in the source gem: rake-compiler
  # stages the extension into the platform gems.
  spec.files.reject! { |f| f =~ /\.(dll|so|dylib|lib|bundle)\Z/ }
  spec.bindir = "exe"
  spec.executables = spec.files.grep(%r{\Aexe/}) { |f| File.basename(f) }
  spec.require_paths = ["lib"]

  # Runtime dependencies
  spec.add_dependency "bindata", "~> 3.0.1"
  spec.add_dependency "lutaml", "~> 0.12.48"
  spec.add_dependency "parslet", "~> 2.0"
  spec.add_dependency "thor", "~> 1.4"
  # Build/runtime dependency of the native extension (extconf requires
  # rb_sys/mkmf at source-gem install time).
  spec.add_dependency "rb_sys", "~> 0.9.130"
end
