# shellcheck shell=bash
# Prepare the official rake-compiler-dock container for a cross build.
#
# gem-build.yml and release.yml build every platform inside the upstream
# ghcr.io/rake-compiler/rake-compiler-dock-image:1.13.0-mri-<platform> image,
# selected through rb-sys-dock's documented RCD_IMAGE override. That image
# carries the Ruby 4.1.0 final cross rubies (its default RUBY_CC_VERSION),
# but unlike oxidize-rb/rb-sys's own rbsys/* images it has no Rust toolchain,
# no libclang, and none of the rb-sys docker recipe's runtime additions (the
# recipe in oxidize-rb/rb-sys docker/ rev 89f7dd9 layers Rust, libclang, the
# target variables and the sudo env_keep entries on top of this exact base).
# Released rb_sys 0.9.130 pins rake-compiler-dock 1.12.0, whose cross-rubies
# map and images carry no Ruby 4.1, so the default rbsys/*:0.9.130 images
# cannot build Ruby 4.1.0 final (oxidize-rb/rb-sys#816, #819;
# lutaml/unibuf#57).
#
# Sourced (`. .github/scripts/dock-prepare.sh <platform>`) as the first
# command in the container, before `bundle install`. It:
#   - restores the rb-sys-dock environment that the official image's sudo
#     wrapper strips (RUBY_TARGET, BUNDLE_PATH) and pins BUNDLER_VERSION to
#     the image's bundler so the lockfile from the host setup-ruby job (written
#     by Bundler 2.x) does not make bundler trampoline to 2.x, which cannot
#     run on the image's Ruby 4.1;
#   - installs libclang (Ubuntu libclang-dev, LLVM 14) for bindgen;
#   - installs the pinned Rust toolchain and its target std (1.100.1:
#     1.101.0 segfaults the x64-mingw-ucrt extension, parsanol/parsanol#750);
#   - exports the target compiler/linker/bindgen variables the rb-sys recipe
#     bakes into its images.
# Nothing here builds or pulls a custom image; once a released rb_sys ships
# a 1.13-oriented dock, this script and the RCD_IMAGE/RUBY_CC_VERSION
# overrides go away (lutaml/unibuf#57).
set -eo pipefail

rust_version=1.100.1

# rb-sys-dock's sudo wrapper (runas) resets the environment to the official
# image's env_keep list, dropping RUBY_TARGET and BUNDLE_PATH. Accept the
# platform as the argument; fall back to RUBY_TARGET, then to the image name.
platform="${1:-${RUBY_TARGET:-}}"
if [ -z "$platform" ] && [ -n "${RCD_IMAGE:-}" ]; then
  platform="${RCD_IMAGE##*-mri-}"
fi
if [ -z "$platform" ] || [ "$platform" = "$RCD_IMAGE" ]; then
  echo "dock-prepare: cannot determine the target platform (pass it as an argument)" >&2
  exit 1
fi
# rake-compiler's RbSys::ExtensionTask reads RUBY_TARGET to enable the
# cross-compile tasks.
export RUBY_TARGET="$platform"

# rb-sys-dock mounts the host bundle cache at /tmp/rb-sys-dock/bundle and
# passes BUNDLE_PATH through the environment; restore it for bundle install.
if [ -z "${BUNDLE_PATH:-}" ] && [ -d /tmp/rb-sys-dock/bundle ]; then
  export BUNDLE_PATH=/tmp/rb-sys-dock/bundle
fi

# The host ruby/setup-ruby job writes Gemfile.lock with the host Bundler
# (2.x for Ruby 3.4). Without pinning BUNDLER_VERSION the container's Bundler
# (4.1.4) installs and switches to the lockfile's Bundler, which crashes on
# Ruby 4.1 (Pathname::SEPARATOR_PAT). The rb-sys recipe pins BUNDLER_VERSION
# in /etc/rubybashrc for the same reason.
bundler_version="$(ruby -e 'require "bundler/version"; print Bundler::VERSION' 2>/dev/null || true)"
if [ -n "$bundler_version" ]; then
  export BUNDLER_VERSION="$bundler_version"
fi

# Platform -> Rust target triple + cross compiler triple. Values mirror the
# oxidize-rb/rb-sys docker/Dockerfile.<platform> ENV blocks, with the paths
# of the official rake-compiler-dock 1.13.0 image.
case "$platform" in
  x86_64-linux)
    rust_target=x86_64-unknown-linux-gnu
    cc=x86_64-linux-gnu-gcc
    cxx=x86_64-linux-gnu-g++
    ar=x86_64-linux-gnu-ar
    linker=x86_64-linux-gnu-gcc
    clang_args=""
    rustflags=""
    ;;
  aarch64-linux)
    rust_target=aarch64-unknown-linux-gnu
    cc=aarch64-linux-gnu-gcc
    cxx=aarch64-linux-gnu-g++
    ar=aarch64-linux-gnu-ar
    linker=aarch64-linux-gnu-gcc
    clang_args="--sysroot=/usr/aarch64-linux-gnu"
    rustflags=""
    ;;
  arm-linux)
    rust_target=arm-unknown-linux-gnueabihf
    cc=arm-linux-gnueabihf-gcc
    cxx=arm-linux-gnueabihf-g++
    ar=arm-linux-gnueabihf-ar
    linker=arm-linux-gnueabihf-gcc
    clang_args="--sysroot=/usr/arm-linux-gnueabihf"
    rustflags=""
    ;;
  x86_64-linux-musl)
    rust_target=x86_64-unknown-linux-musl
    cc=x86_64-unknown-linux-musl-gcc
    cxx=x86_64-unknown-linux-musl-g++
    ar=x86_64-unknown-linux-musl-ar
    linker=x86_64-unknown-linux-musl-gcc
    clang_args="--sysroot=/usr/x86_64-unknown-linux-musl"
    rustflags="-C target-feature=-crt-static"
    ;;
  aarch64-linux-musl)
    rust_target=aarch64-unknown-linux-musl
    cc=aarch64-linux-musl-gcc
    cxx=aarch64-linux-musl-g++
    ar=aarch64-linux-musl-ar
    linker=aarch64-linux-musl-gcc
    clang_args="--sysroot=/usr/aarch64-linux-musl"
    rustflags="-C target-feature=-crt-static"
    ;;
  arm-linux-musl)
    rust_target=arm-unknown-linux-musleabihf
    cc=arm-linux-musleabihf-gcc
    cxx=arm-linux-musleabihf-g++
    ar=arm-linux-musleabihf-ar
    linker=arm-linux-musleabihf-gcc
    clang_args="--sysroot=/usr/arm-linux-musleabihf"
    rustflags="-C target-feature=-crt-static"
    ;;
  x86_64-darwin)
    rust_target=x86_64-apple-darwin
    cc=x86_64-apple-darwin-clang
    cxx=x86_64-apple-darwin-clang++
    ar=x86_64-apple-darwin-ar
    linker=x86_64-apple-darwin-clang
    clang_args="--sysroot=/opt/osxcross/target/SDK/MacOSX11.1.sdk/"
    rustflags=""
    ;;
  arm64-darwin)
    rust_target=aarch64-apple-darwin
    cc=aarch64-apple-darwin-cc
    cxx=aarch64-apple-darwin-c++
    ar=aarch64-apple-darwin-ar
    linker=aarch64-apple-darwin-clang
    clang_args="--sysroot=/opt/osxcross/target/SDK/MacOSX11.1.sdk/"
    rustflags=""
    ;;
  x64-mingw-ucrt)
    rust_target=x86_64-pc-windows-gnu
    cc=x86_64-w64-mingw32-gcc
    cxx=x86_64-w64-mingw32-g++
    ar=x86_64-w64-mingw32-ar
    linker=x86_64-w64-mingw32-gcc
    clang_args="--sysroot=/xpack-mingw/x86_64-w64-mingw32 -I/usr/lib/llvm-14/lib/clang/14.0.0/include"
    rustflags=""
    ;;
  aarch64-mingw-ucrt)
    rust_target=aarch64-pc-windows-gnullvm
    cc=aarch64-w64-mingw32-clang
    cxx=aarch64-w64-mingw32-clang++
    ar=aarch64-w64-mingw32-ar
    linker=aarch64-w64-mingw32-clang
    clang_args="--target=aarch64-w64-mingw32 --sysroot=/llvm-mingw/aarch64-w64-mingw32"
    rustflags=""
    ;;
  *)
    echo "dock-prepare: unsupported RUBY_TARGET '$RUBY_TARGET'" >&2
    exit 1
    ;;
esac

slug="${rust_target//-/_}"
upper="$(printf '%s' "$rust_target" | tr '[:lower:]-' '[:upper:]_')"

# The darwin and mingw toolchains live outside /usr/bin; the image's
# /etc/rubybashrc normally adds them to PATH (BASH_ENV), keep it explicit.
case "$RUBY_TARGET" in
  x86_64-darwin | arm64-darwin)
    export PATH="/opt/osxcross/target/bin:$PATH"
    ;;
  x64-mingw-ucrt)
    export PATH="/xpack-mingw/bin:$PATH"
    ;;
  aarch64-mingw-ucrt)
    export PATH="/llvm-mingw/bin:$PATH"
    ;;
esac

# libclang for bindgen (the Ubuntu 22.04 packages are LLVM 14).
if [ ! -e /usr/lib/llvm-14/lib/libclang.so ]; then
  sudo DEBIAN_FRONTEND=noninteractive apt-get update -qq
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends libclang-dev
fi
export LIBCLANG_PATH=/usr/lib/llvm-14/lib

# Pinned Rust toolchain, installed into the same CARGO_HOME/RUSTUP_HOME the
# rb-sys recipe uses (rb-sys-dock mounts the host cargo registry there).
export RUSTUP_HOME=/usr/local/rustup
export CARGO_HOME=/usr/local/cargo
if [ ! -w "$CARGO_HOME" ] || [ ! -w "$RUSTUP_HOME" ]; then
  sudo mkdir -p "$RUSTUP_HOME" "$CARGO_HOME"
  sudo chown "$(id -u):$(id -g)" "$RUSTUP_HOME" "$CARGO_HOME"
fi
export PATH="$CARGO_HOME/bin:$PATH"

if [ ! -x "$CARGO_HOME/bin/rustup" ]; then
  td="$(mktemp -d)"
  url="https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init"
  curl --retry 3 --proto '=https' --tlsv1.2 -sSfL "$url" -o "$td/rustup-init"
  curl --retry 3 --proto '=https' --tlsv1.2 -sSfL "$url.sha256" -o "$td/rustup-init.sha256"
  sed -i 's:\*target/x86_64-unknown-linux-gnu/release/::' "$td/rustup-init.sha256"
  (cd "$td" && sha256sum -c rustup-init.sha256)
  chmod +x "$td/rustup-init"
  "$td/rustup-init" --no-modify-path --profile minimal --default-toolchain "$rust_version" -y
fi

toolchain="$rust_version-x86_64-unknown-linux-gnu"
export RUSTUP_TOOLCHAIN="$toolchain"
rustup target add "$rust_target" --toolchain "$toolchain"

# Target environment: the rb-sys recipe's Dockerfile ENV block. The Rust
# compiled fallback (Ruby 4.1) picks up CC_<slug>/AR_<slug>; bindgen reads
# BINDGEN_EXTRA_CLANG_ARGS_<slug>; cargo links with CARGO_TARGET_*_LINKER.
export RUST_TARGET="$rust_target"
export CARGO_BUILD_TARGET="$rust_target"
export "CC_${slug}=${cc}"
export "CXX_${slug}=${cxx}"
export "AR_${slug}=${ar}"
export "CARGO_TARGET_${upper}_LINKER=${linker}"
if [ -n "$clang_args" ]; then
  export "BINDGEN_EXTRA_CLANG_ARGS_${slug}=${clang_args}"
fi
if [ -n "$rustflags" ]; then
  export "CARGO_TARGET_${upper}_RUSTFLAGS=${rustflags}"
  # The generated Makefile exports RUSTFLAGS (it carries the rb-sys --cfg
  # flags), and cargo ignores CARGO_TARGET_*_RUSTFLAGS whenever RUSTFLAGS is
  # set; put the musl crt-static flag in RUSTFLAGS too, as the rb-sys
  # recipe's rubybashrc does.
  export RUSTFLAGS="${rustflags}${RUSTFLAGS:+ ${RUSTFLAGS}}"
fi
# Used by any pkg-config probe during the build (the recipe sets it too).
export PKG_CONFIG_ALLOW_CROSS=1
