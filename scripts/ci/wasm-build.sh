#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  checker) export NORN_WASM_ENGINE=0 ;;
  engine) export NORN_WASM_ENGINE=1 ;;
  cell) export NORN_WASM_TARGET=cell ;;
  cell-conformance) export NORN_WASM_TARGET=cell-conformance ;;
  *) echo "supply checker, engine, cell or cell-conformance" >&2; exit 2 ;;
esac
source scripts/ci/task-env.sh --cache-functions
set_compiler_report "wasm-$1"
out="$PWD/target/moon/wasm/$1"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/wasm"
rm -rf -- "$out"
bash crates/norn-checker-wasm/scripts/build-pkg.sh "$out"
