#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export NORN_CHECKER_WASM_PARITY_OUT="$upstream/native-parity"
export CI=true
ensure_tool wasm-bindgen-cli 0.2.129 wasm-bindgen
export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
cargo test --locked -p norn-checker-wasm --test parity -- --test-threads=1
node crates/norn-checker-wasm/tests/parity/parity.mjs "$NORN_CHECKER_WASM_PKG" "$NORN_CHECKER_WASM_PARITY_OUT"
node crates/norn-checker-wasm/tests/parity/engine-parity.mjs "$NORN_CHECKER_WASM_PKG" "$PWD/target/moon/wasm/engine"
export NORN_CELL_WASM_PARITY_OUT="$upstream/cell-parity"
cargo test --locked -p norn-cell-wasm --test parity
cargo test --locked -p norn-cell --test suites v2_local_cell::
node crates/norn-cell-wasm/tests/parity/parity.mjs "$PWD/target/moon/wasm/cell" "$NORN_CELL_WASM_PARITY_OUT"
(cd tools/norn-ts && bun ../../crates/norn-cell-wasm/tests/parity/demo.ts "$PWD/../../target/moon/wasm/cell" "$NORN_CELL_WASM_PARITY_OUT")
