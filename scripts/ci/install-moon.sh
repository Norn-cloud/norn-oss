#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=2.6.8
case "$(uname -sm)" in
  'Linux x86_64') platform=x86_64-unknown-linux-gnu; digest=230bbcf12204f8e265e9fba57abe3e292823fc294c338c81a76b87fd837144e9 ;;
  'Linux aarch64') platform=aarch64-unknown-linux-gnu; digest=66f69f5d4afc83ed9c19605ea55d920c33847ce816ac186b92c71a73c62a37af ;;
  *) echo "Moon bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
binary_digest=
if [[ $platform == x86_64-* ]]; then
  binary_digest=079ef5a889f096dfc9febca6beadefaed248cdd5636f47d2fc0bcc1f4e19f54a
fi
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
# Check a private copy before executing anything from a prebuilt runner.
baked="$HOME/.local/bin/moon"
if [[ -n $binary_digest && -f $baked && $dest != "$HOME/.local/bin" ]] &&
  cp "$baked" "$scratch/candidate" &&
  printf '%s  %s\n' "$binary_digest" "$scratch/candidate" | sha256sum --check --status; then
  install -Dm755 "$scratch/candidate" "$dest/moon"
  exit 0
fi
asset=moon_cli-$platform
curl --fail --silent --show-error --location --retry 3 \
  "https://github.com/moonrepo/moon/releases/download/v$version/$asset.tar.xz" -o "$scratch/moon.tar.xz"
printf '%s  %s\n' "$digest" "$scratch/moon.tar.xz" | sha256sum --check --status
tar -xJf "$scratch/moon.tar.xz" -C "$scratch" "$asset/moon"
# Also bind the extracted digest to the checksum-pinned release on cold runs.
if [[ -n $binary_digest ]]; then
  printf '%s  %s\n' "$binary_digest" "$scratch/$asset/moon" | sha256sum --check --status
fi
mkdir -p "$dest"
install -m 755 "$scratch/$asset/moon" "$dest/moon"
