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
bash "$studio/scripts/stage-review.sh" "$app"
mkdir "$app/.exact"
ln -s "$checkout" "$app/.exact/checkout"
cp exact/app.{ts,contract,json} draft.ts "$app/"
mkdir "$app/adapter"
cp adapter/phrases.ts "$app/adapter/"
cd "$app"
EXACT_FEEDBACK=0 bun "$checkout/host/web-js/build.mjs" "$app" --production --render none --out "$root/web"
