# frozen_string_literal: true

require_relative "lib/rb_sys/version"

# Vendored copy of the rb_sys 0.9.130 gem (third_party/rb_sys/UNIBUF_PATCH.md).
# Used only through the Gemfile for building; the published unibuf gem still
# depends on the released rb_sys gem.
Gem::Specification.new do |spec|
  spec.name = "rb_sys"
  spec.version = RbSys::VERSION
  spec.authors = ["Ian Ker-Seymer"]
  spec.email = ["i.kerseymer@gmail.com"]

  spec.summary = "Helpers for compiling Rust extensions for ruby"
  spec.homepage = "https://oxidize-rb.github.io/rb-sys/"
  spec.licenses = ["MIT", "Apache-2.0"]

  spec.metadata = {
    "homepage_uri" => "https://oxidize-rb.github.io/rb-sys/",
    "source_code_uri" => "https://github.com/oxidize-rb/rb-sys",
    "rubygems_mfa_required" => "true",
  }

  spec.required_ruby_version = ">= 2.7.0"

  spec.files = Dir.glob("{lib,exe}/**/*") + %w[
    README.md
    LICENSE-MIT
    LICENSE-APACHE
    UNIBUF_PATCH.md
  ]
  spec.bindir = "exe"
  spec.executables = ["rb-sys-dock"]
  spec.require_paths = ["lib"]

  # Upstream 0.9.130 pins rake-compiler-dock = 1.12.0, whose cross-rubies map
  # and images have no Ruby 4.1; 1.13.0 carries the 4.1.0 final cross rubies.
  spec.add_dependency "rake-compiler-dock", "= 1.13.0"
end
