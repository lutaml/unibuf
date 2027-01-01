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
# Released rb_sys (0.9.130) pins rake-compiler-dock = 1.12.0, whose
# cross-rubies map has no Ruby 4.1; the workflows select the official
# rake-compiler-dock 1.13.0 image via RCD_IMAGE, pass RUBY_CC_VERSION
# directly, and install the pinned Rust toolchain inside the container
# (.github/scripts/dock-prepare.sh) until a released rb_sys ships the 1.13.0
# dock (oxidize-rb/rb-sys#816, #819; lutaml/unibuf#57).
gem "rb_sys"
