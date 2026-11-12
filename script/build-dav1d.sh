#!/usr/bin/env bash
# Builds dav1d, the AV1 decoder, as a static library, so a bundled FFmpeg
# links it into CrabCord and AV1 plays without dav1d being installed.
# Usage: build-dav1d.sh PREFIX, then point PKG_CONFIG_PATH at
# PREFIX/lib/pkgconfig for the build. Needs meson, ninja and nasm.
set -euo pipefail

version=1.5.4
prefix=${1:?usage: build-dav1d.sh PREFIX}
mkdir -p "$prefix"
prefix=$(cd "$prefix" && pwd)
src=$(mktemp -d)
trap 'rm -rf "$src"' EXIT

git clone --quiet --depth 1 --branch "$version" https://code.videolan.org/videolan/dav1d.git "$src"
meson setup "$src/build" "$src" --prefix="$prefix" --libdir=lib --buildtype=release \
  -Ddefault_library=static -Denable_tools=false -Denable_tests=false
ninja -C "$src/build" install

# Under its own name, so the linker can't pick a system libdav1d.so in its
# place: other libraries' search paths come before this one.
mv "$prefix/lib/libdav1d.a" "$prefix/lib/libdav1d_static.a"
perl -pi -e 's/-ldav1d\b/-ldav1d_static/' "$prefix/lib/pkgconfig/dav1d.pc"
