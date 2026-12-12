#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
export CI=true
profile=${NORN_PARITY_PROFILE:-test}
ensure_tool wasm-bindgen-cli 0.2.129 wasm-bindgen
mode=${1:-all}
case $mode in
  --checker|--cell|--demo|--compare) out="$PWD/target/moon/native-parity" ;;
  all) out=$upstream ;;
  *) echo "expected --checker, --cell, --demo or --compare" >&2; exit 2 ;;
esac
export NORN_CHECKER_WASM_PARITY_OUT="$out/checker"
export NORN_CELL_WASM_PARITY_OUT="$out/cell"
# Each native producer owns a disjoint output directory. Either sibling
# may already have been restored from the task cache.
if [[ $mode == all || $mode == --checker ]]; then
  rm -rf -- "$NORN_CHECKER_WASM_PARITY_OUT"
  with_checks_cache checker cargo test --locked --profile "$profile" -p norn-checker-wasm --test parity -- --test-threads=1
fi
if [[ $mode == all || $mode == --cell ]]; then
  rm -rf -- "$NORN_CELL_WASM_PARITY_OUT"
  with_checks_cache cell cargo test --locked --profile "$profile" -p norn-cell-wasm
fi
export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
if [[ $mode == all || $mode == --compare ]]; then
  node crates/norn-checker-wasm/tests/parity/parity.mjs "$NORN_CHECKER_WASM_PKG" "$NORN_CHECKER_WASM_PARITY_OUT"
  node crates/norn-checker-wasm/tests/parity/engine-parity.mjs "$NORN_CHECKER_WASM_PKG" "$PWD/target/moon/wasm/engine"
  node crates/norn-cell-wasm/tests/parity/parity.mjs "$PWD/target/moon/wasm/cell" "$NORN_CELL_WASM_PARITY_OUT" "$PWD/target/moon/wasm/cell-conformance"
fi
if [[ $mode == all || $mode == --demo ]]; then
  export NORN_CELL_WASM_DEMO="$PWD/target/moon/wasm/cell"
  with_checks_cache demo cargo test --locked --profile "$profile" -p norn-cell-do --test suites v2_routes:: -- --nocapture
fi
