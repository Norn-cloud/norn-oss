#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=2.0.0
case "$(uname -sm)" in
  'Linux x86_64') platform=x86_64-unknown-linux-musl; digest=4445aa0a35cb9e2eae79a7b825fc848838dba7fe23732699e6757087e1f99771 ;;
  'Linux aarch64') platform=aarch64-unknown-linux-musl; digest=d197fb10aaa51316b58be3f0f28f82c85fac68d9ccce50a53a6320d8a0c923da ;;
  *) echo "mbx bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
binary_digest=
if [[ $platform == x86_64-* ]]; then
  binary_digest=1abfc056272ab282b3b91945da836da6dda80b095cf59290fa563e8d325cab87
fi
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
# Check a private copy before executing anything from a prebuilt runner.
baked="$HOME/.local/bin/mbx"
if [[ -n $binary_digest && -f $baked && $dest != "$HOME/.local/bin" ]] &&
  cp "$baked" "$scratch/candidate" &&
  printf '%s  %s\n' "$binary_digest" "$scratch/candidate" | sha256sum --check --status; then
  install -Dm755 "$scratch/candidate" "$dest/mbx"
  exit 0
fi
asset=mbx-$platform
curl --fail --silent --show-error --location --retry 3 \
  "https://github.com/jdx/mr-boxington/releases/download/v$version/$asset.tar.gz" -o "$scratch/mbx.tar.gz"
printf '%s  %s\n' "$digest" "$scratch/mbx.tar.gz" | sha256sum --check --status
tar -xzf "$scratch/mbx.tar.gz" -C "$scratch" mbx
# Also bind the extracted digest to the checksum-pinned release on cold runs.
if [[ -n $binary_digest ]]; then
  printf '%s  %s\n' "$binary_digest" "$scratch/mbx" | sha256sum --check --status
fi
mkdir -p "$dest"
install -m 755 "$scratch/mbx" "$dest/mbx"
