#!/usr/bin/env bash
set -euo pipefail
dest=${1:?supply an installation directory}
version=2.6.8
case "$(uname -sm)" in
  'Linux x86_64') platform=x86_64-unknown-linux-gnu; digest=230bbcf12204f8e265e9fba57abe3e292823fc294c338c81a76b87fd837144e9 ;;
  'Linux aarch64') platform=aarch64-unknown-linux-gnu; digest=66f69f5d4afc83ed9c19605ea55d920c33847ce816ac186b92c71a73c62a37af ;;
  *) echo "Moon bootstrap requires Linux x86_64 or Linux aarch64" >&2; exit 1 ;;
esac
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
asset=moon_cli-$platform
curl --fail --silent --show-error --location --retry 3 \
  "https://github.com/moonrepo/moon/releases/download/v$version/$asset.tar.xz" -o "$scratch/moon.tar.xz"
printf '%s  %s\n' "$digest" "$scratch/moon.tar.xz" | sha256sum --check --status
tar -xJf "$scratch/moon.tar.xz" -C "$scratch" "$asset/moon"
mkdir -p "$dest"
install -m 755 "$scratch/$asset/moon" "$dest/moon"
