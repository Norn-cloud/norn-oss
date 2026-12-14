#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=0.52.0
digest=7a7dbcf72c51b8f819c3c0b3596f117cedfd6ecb85454243dd6c98c297dc666b
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo "cargo-public-api: no pinned binary for $(uname -sm)" >&2; exit 1; }
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
curl -fsSL --retry 3 -o "$scratch/cargo-public-api.tar.gz" \
  "https://github.com/cargo-bins/cargo-quickinstall/releases/download/cargo-public-api-$version/cargo-public-api-$version-x86_64-unknown-linux-musl.tar.gz"
printf '%s  %s\n' "$digest" "$scratch/cargo-public-api.tar.gz" | sha256sum -c --quiet -
tar -xzf "$scratch/cargo-public-api.tar.gz" -C "$scratch" cargo-public-api
mkdir -p "$dest"
install -m 755 "$scratch/cargo-public-api" "$dest/cargo-public-api"
"$dest/cargo-public-api" --version
