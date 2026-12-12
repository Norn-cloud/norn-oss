#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
source scripts/ci/checks-cache.sh
export CI=true
profile=${NORN_PARITY_PROFILE:-test}
ensure_tool wasm-bindgen-cli 0.2.129 wasm-bindgen
case ${1:-all} in
  --native|--compare) out="$PWD/target/moon/native-parity" ;;
  all) out=$upstream ;;
  *) echo "expected --native or --compare" >&2; exit 2 ;;
esac
export NORN_CHECKER_WASM_PARITY_OUT="$out/checker"
export NORN_CELL_WASM_PARITY_OUT="$out/cell"
if [[ ${1:-} != --compare ]]; then
  # Only the native oracles execute here. The JS comparisons need built packages.
  rm -rf -- "$NORN_CHECKER_WASM_PARITY_OUT" "$NORN_CELL_WASM_PARITY_OUT"
  with_checks_cache checker cargo test --locked --profile "$profile" -p norn-checker-wasm --test parity -- --test-threads=1
  with_checks_cache cell cargo test --locked --profile "$profile" -p norn-cell-wasm
  if [[ ${1:-} == --native ]]; then
    # Compile the demo host while WASM is building. The comparison still runs
    # cargo test, including when Moon restored only the oracle files.
    with_checks_cache demo cargo test --locked --profile "$profile" -p norn-cell-do --test suites --no-run
    exit 0
  fi
fi
export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
node crates/norn-checker-wasm/tests/parity/parity.mjs "$NORN_CHECKER_WASM_PKG" "$NORN_CHECKER_WASM_PARITY_OUT"
node crates/norn-checker-wasm/tests/parity/engine-parity.mjs "$NORN_CHECKER_WASM_PKG" "$PWD/target/moon/wasm/engine"
node crates/norn-cell-wasm/tests/parity/parity.mjs "$PWD/target/moon/wasm/cell" "$NORN_CELL_WASM_PARITY_OUT" "$PWD/target/moon/wasm/cell-conformance"
NORN_CELL_WASM_DEMO="$PWD/target/moon/wasm/cell" with_checks_cache demo cargo test --locked --profile "$profile" -p norn-cell-do --test suites v2_routes:: -- --nocapture
