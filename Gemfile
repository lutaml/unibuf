# frozen_string_literal: true

source "https://rubygems.org"

# Specify your gem's dependencies in unibuf.gemspec
gemspec

gem "openssl", "~> 3.0"
gem "rake"
gem "rspec"
gem "rubocop"
gem "rubocop-performance"
gem "rubocop-rake"
gem "rubocop-rspec"
gem "simplecov"

# The native Rust extension: rake-compiler drives the compile, and the
# cross-gem dock derives the native:<platform> tasks (the parsanol flow).
gem "rake-compiler"
# The released rb_sys (0.9.130) pins rake-compiler-dock = 1.12.0 and its
# rbsys/* images carry no Ruby 4.1.0 cross ruby. The vendored copy in
# third_party/rb_sys pins rake-compiler-dock 1.13.0 and points rb-sys-dock's
# default image at the 4.1.0-final images this repository publishes (see
# third_party/rb_sys/UNIBUF_PATCH.md). Drop it once a released rb_sys ships
# a rake-compiler-dock >= 1.13.0 dock image (lutaml/unibuf#43).
gem "rb_sys", path: "third_party/rb_sys"
