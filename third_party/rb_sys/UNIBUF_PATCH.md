# Vendored rb_sys 0.9.130

`third_party/rb_sys` is a minimal patch of the released `rb_sys` 0.9.130 gem
(<https://github.com/oxidize-rb/rb-sys>, dual-licensed MIT / Apache-2.0; the
upstream `LICENSE-MIT`, `LICENSE-APACHE` and `README.md` are copied verbatim).
It is loaded through the Gemfile (`gem "rb_sys", path: "third_party/rb_sys"`)
for building only and is not shipped in the unibuf gem.

## Why

`rb_sys` 0.9.130 pins `rake-compiler-dock = 1.12.0`, whose cross-rubies map
and `rbsys/*` docker images carry no Ruby 4.1.0 final cross ruby, and its
`rb-sys-dock` defaults to `rbsys/<platform>:<version>`. Upstream has not yet
released `rb_sys` 0.9.131 with a `rake-compiler-dock >= 1.13.0` dock
(oxidize-rb/rb-sys#819). unibuf builds magnus 0.9.5 extensions for Ruby 4.1,
so it needs `rake-compiler-dock` 1.13.0 (Ruby 4.1.0 final cross rubies,
2026-12-26).

## Patch

1. `rb_sys.gemspec` (reconstructed from the installed 0.9.130 spec):
   `rake-compiler-dock` runtime dependency changed from `= 1.12.0` to
   `= 1.13.0`.
2. `exe/rb-sys-dock` (`set_env`): the default `RCD_IMAGE` changed from
   `rbsys/#{ruby_platform}:#{version}` to
   `ghcr.io/lutaml/rb-sys-dock-image:#{version}-#{ruby_platform}`.
   `RCD_IMAGE` / `RCD_IMAGE_VERSION` overrides still take precedence.
3. `lib/rb_sys/toolchain_info.rb`: `@rake_compiler_dock_image` changed from
   `rbsys/#{platform}:#{RbSys::VERSION}` to the same published image, for
   consistency.
4. `lib/rb_sys/cargo_builder/link_flag_converter.rb`: the four link-flag
   regexes with overlapping quantifiers (CodeQL `rb/polynomial-redos`) are
   rewritten to their linear equivalents (`(\w+\S+)` -> `(\w\S+)`,
   `(.+)` -> `(\S.*)`, `(.*)` -> `(\S.*)?`). Matching is unchanged for real
   linker flags; only the meaningless all-whitespace `-L ` / `-F ` input
   differs.

Everything else is the unmodified 0.9.130 gem code.

## Images

`.github/workflows/dock-image.yml` builds the ten platform images from the
oxidize-rb/rb-sys docker recipe at commit
`89f7dd964034567155c3dbf9a296402058659a1e` on the
`ghcr.io/rake-compiler/rake-compiler-dock-image:1.13.0-mri-<platform>` base
(Rust 1.100.1 pinned), and pushes them as
`ghcr.io/lutaml/rb-sys-dock-image:0.9.130-<platform>`. The GHCR package is
private to the lutaml organization: the build workflows log in with
`GITHUB_TOKEN` (`packages: read`) before running rb-sys-dock; local
cross-builds need `docker login ghcr.io`.

## Removal

When a released `rb_sys` pins `rake-compiler-dock >= 1.13.0` and publishes
Ruby 4.1.0 final dock images (oxidize-rb/rb-sys#819), restore
`gem "rb_sys"` in the Gemfile and drop this directory.
