# frozen_string_literal: true

# The Rust extension targets the CRuby C API through rb_sys/magnus. On
# engines whose C-extension story cannot build it (JRuby has no
# C-extension support; TruffleRuby cannot load magnus-produced
# cdylibs), when the pure-Ruby backend is requested explicitly, or
# when no Rust toolchain is present, emit a no-op Makefile so the
# source gem installs cleanly — the Ruby unibuf gem falls back to its
# pure-Ruby parsers at runtime. The toolchain check matters for
# platforms the cross-gem matrix does not precompile (arm-linux,
# musl): without it, `gem install` fails on machines that never asked
# for a compiler.
def write_noop_makefile!(reason)
  File.write("Makefile", <<~MAKEFILE)
    all:
    install:
    clean:
  MAKEFILE
  warn "unibuf: skipping the Rust extension (#{reason}) " \
       "(pure-Ruby backend will be used)"
  exit 0
end

write_noop_makefile!("UNIBUF_PURE_RUBY=1") if ENV["UNIBUF_PURE_RUBY"] == "1"
write_noop_makefile!("UNIBUF_NATIVE=0") if ENV["UNIBUF_NATIVE"] == "0"
write_noop_makefile!(RUBY_ENGINE) if RUBY_ENGINE != "ruby"

require "mkmf"

# A missing toolchain is an install-time fallback, not an error: the
# source gem must install on any Ruby. (UNIBUF_NATIVE=1 forces a build
# attempt — useful to fail loudly where the extension is required.)
unless ENV["UNIBUF_NATIVE"] == "1" || find_executable("cargo")
  write_noop_makefile!("no cargo on PATH")
end

require "rb_sys/mkmf"

create_rust_makefile("unibuf/unibuf_native") do |r|
  # Debug builds in dev, release in production.
  r.profile = ENV.fetch("RB_SYS_CARGO_PROFILE", :dev).to_sym

  # cargo rustc builds dependency cdylibs verbatim; every dylib in the
  # build resolves ruby symbols from the host process at load time, so
  # every link must tolerate undefined symbols. (extconf runs as a
  # subprocess, so this must be baked into the Makefile.)
  if RbConfig::CONFIG["host_os"].include?("darwin")
    r.extra_rustflags = %w[-C link-arg=-Wl,-undefined,dynamic_lookup]
  end

  # rb-sys uses Ruby's `CC` as the Rust linker. mswin Ruby 4.1 builds
  # with clang-cl, whose driver does not accept the MSVC linker flags
  # rustc passes directly (`/NOLOGO`, `/DEF:...`) unless they follow
  # `/link`. rustc's MSVC linker invocation is native to lld-link (which
  # ships beside clang-cl and in LLVM installations), so link through
  # lld-link when present.
  cc = RbConfig::CONFIG["CC"].to_s.split.first.to_s
  if File.basename(cc).match?(/clang-cl(\.exe)?\z/i) && find_executable("lld-link")
    # Use the bare command name rather than find_executable's full path: the
    # Visual Studio LLVM directory contains spaces, which mkmf's shell
    # unescaping splits in the generated Makefile. rustc resolves the name
    # through PATH.
    r.extra_rustc_args.push("-C", "linker=lld-link")
  end

  # Stable API compiled fallback for ruby-head and older Rubies.
  r.use_stable_api_compiled_fallback = true

  r.force_install_rust_toolchain = false
end
