#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
ty_version=1.0.0
ruff_version=0.17.6
case "$(uname -sm)" in
  'Linux x86_64')
    platform=x86_64-unknown-linux-gnu
    ty_digest=ad58868bf4a0bf9655d21a310f9e5970f92cb22ba3d3202cd63f2de61a3046b2
    ruff_digest=94b33791f48cd54ab35ad673a443a5c001d3e6d87effeaba9899070b700d45f3
    ;;
  'Linux aarch64')
    platform=aarch64-unknown-linux-gnu
    ty_digest=a3e860f226e423b5dcb2f44683cd11af965731cd520b27021949d1fb7d79889d
    ruff_digest=d4eea36ee6228f6c6bbcf0aea4ebf66fe0e595eedc6cffe628d7b8ba3623390f
    ;;
  *) echo "Python Rust tool bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p "$dest"
fetch_bin() {
  local name=$1 repo=$2 version=$3 digest=$4 asset="$1-$platform"
  curl --fail --silent --show-error --location --retry 3 \
    "https://github.com/$repo/releases/download/$version/$asset.tar.gz" -o "$scratch/$name.tar.gz"
  printf '%s  %s\n' "$digest" "$scratch/$name.tar.gz" | sha256sum --check --status
  tar -xzf "$scratch/$name.tar.gz" -C "$scratch" "$asset/$name"
  install -m 755 "$scratch/$asset/$name" "$dest/$name"
}
fetch_bin ty astral-sh/ty "$ty_version" "$ty_digest"
fetch_bin ruff astral-sh/ruff "$ruff_version" "$ruff_digest"
