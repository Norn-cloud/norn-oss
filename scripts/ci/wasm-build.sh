#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  checker) export NORN_WASM_ENGINE=0 ;;
  engine) export NORN_WASM_ENGINE=1 ;;
  cell) export NORN_WASM_TARGET=cell ;;
  *) echo "supply checker, engine or cell" >&2; exit 2 ;;
esac
out="$PWD/target/moon/wasm/$1"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/wasm"
rm -rf -- "$out"
bash crates/norn-checker-wasm/scripts/build-pkg.sh "$out"
