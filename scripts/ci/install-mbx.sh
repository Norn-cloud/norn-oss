#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=1.32.0
case "$(uname -sm)" in
  'Linux x86_64') platform=x86_64-unknown-linux-musl; digest=2059df53825af2235946bb838b927b775e81a1268541e45edccce038020adfbc ;;
  'Linux aarch64') platform=aarch64-unknown-linux-musl; digest=e2cb5d95ecb2cf84dc6ae2de0d65b24e1078f21e5ca87dd3ad86627d09befdaf ;;
  *) echo "mbx bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
asset=mbx-$platform
curl --fail --silent --show-error --location --retry 3 \
  "https://github.com/jdx/mr-boxington/releases/download/v$version/$asset.tar.gz" -o "$scratch/mbx.tar.gz"
printf '%s  %s\n' "$digest" "$scratch/mbx.tar.gz" | sha256sum --check --status
tar -xzf "$scratch/mbx.tar.gz" -C "$scratch" mbx
mkdir -p "$dest"
install -m 755 "$scratch/mbx" "$dest/mbx"
