#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=2.0.0
case "$(uname -sm)" in
  'Linux x86_64') platform=x86_64-unknown-linux-musl; digest=4445aa0a35cb9e2eae79a7b825fc848838dba7fe23732699e6757087e1f99771 ;;
  'Linux aarch64') platform=aarch64-unknown-linux-musl; digest=d197fb10aaa51316b58be3f0f28f82c85fac68d9ccce50a53a6320d8a0c923da ;;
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
