#!/usr/bin/env bash
set -euo pipefail
umask 077
studio=$(cd "$(dirname "$0")/.." && pwd)
if [[ $# == 1 ]]; then
  mkdir "$1"
  cp "$studio"/exact/{app.forma,cardinality.ts,navigation.ts,controls.contract,registry.contract,action.contract,review.contract,review.ts,directory.contract,lookup.ts,studio-stream.contract,studio-stream-blocks.ts,studio-intent-composer.ts} "$1/"
elif [[ $# != 2 || $2 != --studio || ! -f $1/app.json ]]; then
  echo "Usage: $0 NEW_EXACT_STAGE_DIRECTORY" >&2
  exit 2
fi
cd "$1"
mkdir -p assets
for family in geist geist-mono manrope; do
  package="$studio/node_modules/@fontsource-variable/$family"
  cp "$package/files/$family-latin-wght-normal.woff2" "assets/$family.woff2"
  cp "$package/LICENSE" "assets/$family-LICENSE.txt"
done
cp "$studio/public/favicon-48.png" assets/norn.png
cp "$studio"/exact/marks/*.svg assets/
bun "$studio/scripts/stage-icons.ts" "$PWD/assets"
bun "$studio/scripts/exact-strings.ts" "$PWD"
