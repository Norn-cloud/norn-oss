#!/usr/bin/env bash
# Download and verify the official prebuilt libduckdb shared library + C headers.
# Avoids compiling DuckDB's C++ amalgamation from source (-O0) in CI and ships
# -O3 shared binaries with built-in json and parquet support.
set -euo pipefail
dest=${1:?supply an installation directory}
version=2.0.1
case "$(uname -sm)" in
  'Linux x86_64')
    arch=amd64
    digest=e25502612fed533a243b61f23a2a574daad030e7e88906222a5f0ab30d06769e
    ;;
  'Linux aarch64')
    arch=arm64
    digest=811e8b4d0226f5e531f583aadc798070ffb33b350e3823be563a2ebeb2c68593
    ;;
  *) echo "libduckdb bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
cache=${XDG_CACHE_HOME:-$HOME/.cache}/norn-ci
archive="$cache/duckdb-shared-libs-linux-${arch}-${version}.tar.gz"
mkdir -p "$cache" "$dest"
if ! { [[ -f $archive ]] && printf '%s  %s\n' "$digest" "$archive" | sha256sum -c --quiet - > /dev/null 2>&1; }; then
  curl --fail --silent --show-error --location --retry 3 \
    "https://github.com/duckdb/duckdb/releases/download/v${version}/duckdb-shared-libs-linux-${arch}.tar.gz" \
    -o "$archive.part"
  mv -f "$archive.part" "$archive"
  printf '%s  %s\n' "$digest" "$archive" | sha256sum -c --quiet -
fi
tar -xzf "$archive" -C "$dest"
test -f "$dest/libduckdb.so" && test -f "$dest/duckdb.h"
