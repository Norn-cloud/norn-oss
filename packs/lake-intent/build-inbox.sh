#!/usr/bin/env bash
set -euo pipefail
umask 077
checkout=$(cd "${EXACT_CHECKOUT:?Set EXACT_CHECKOUT to the Studio Exact checkout}" && pwd)
cd "$(dirname "$0")"
studio=$(cd ../../apps/studio && pwd)
revision=$(sed -n 's/^revision=\([0-9a-f]\{40\}\)$/\1/p' "$studio/scripts/exact-studio.sh")
if [[ -z "$revision" || $(git -C "$checkout" rev-parse HEAD) != "$revision" ]]; then
  echo "Expected Studio Exact revision $revision" >&2
  exit 1
fi
root="${XDG_CACHE_HOME:-$HOME/.cache}/norn/lake-inbox"
mkdir -p "$root"
stage=$(mktemp -d "$root/build.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/inbox"
mkdir -p "$app/assets" "$app/.exact"
ln -s "$checkout" "$app/.exact/checkout"
cp exact/app.{ts,contract,json} "$studio/exact/app.forma" "$app/"
for family in manrope geist geist-mono; do
  package="$studio/node_modules/@fontsource-variable/$family"
  cp "$package/files/$family-latin-wght-normal.woff2" "$app/assets/$family.woff2"
  cp "$package/LICENSE" "$app/assets/$family-LICENSE.txt"
done
cp "$studio/exact/navigation.ts" "$studio/exact/registry.contract" "$app/"
cp "$studio"/exact/marks/*.svg "$app/assets/"
bun "$studio/scripts/exact-strings.ts" "$app"
cp "$studio/public/favicon-48.png" "$app/assets/norn.png"
cd "$app"
EXACT_FEEDBACK=0 bun "$checkout/host/web-js/build.mjs" "$app" --production --render none --out "$root/web"
