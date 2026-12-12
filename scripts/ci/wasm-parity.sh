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
mode=${1:-all}
case $mode in
  --checker|--cell|--build-demo|--demo|--compare-checker|--compare-engine|--compare-cell) out="$PWD/target/moon/native-parity" ;;
  all) out=$upstream ;;
  *) echo "expected --checker, --cell, --build-demo, --demo or --compare-{checker,engine,cell}" >&2; exit 2 ;;
esac
host="$out/host/suites"
if [[ $mode == --build-demo ]]; then
  # Cargo reports the executable even on a fresh build. Never glob for a
  # possibly stale binary from another profile or feature combination.
  rm -f -- "$host"
  with_checks_cache demo cargo test --locked --profile "$profile" -p norn-cell-do --test suites --no-run --message-format=json-render-diagnostics > "$upstream/artifacts"
  binary=$(python3 -I - "$upstream/artifacts" <<'PYTHON'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as stream:
    executable, = (item["executable"] for item in map(json.loads, stream)
                   if item["reason"] == "compiler-artifact" and item["target"]["name"] == "suites"
                   and item["target"]["kind"] == ["test"] and item.get("executable"))
print(executable)
PYTHON
  )
  install -Dm755 -- "$binary" "$host"
  # Keep the original in Cargo's output tree for diagnostics.
  if [[ ${GITHUB_ACTIONS:-} == true && $(uname -s) == Linux ]]; then
    strip --strip-unneeded "$host"
  fi
  exit
fi
ensure_tool wasm-bindgen-cli 0.2.129 wasm-bindgen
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
if [[ $mode == all || $mode == --compare-checker ]]; then
  node crates/norn-checker-wasm/tests/parity/parity.mjs "$NORN_CHECKER_WASM_PKG" "$NORN_CHECKER_WASM_PARITY_OUT"
fi
if [[ $mode == all || $mode == --compare-engine ]]; then
  node crates/norn-checker-wasm/tests/parity/engine-parity.mjs "$NORN_CHECKER_WASM_PKG" "$PWD/target/moon/wasm/engine"
fi
if [[ $mode == all || $mode == --compare-cell ]]; then
  node crates/norn-cell-wasm/tests/parity/parity.mjs "$PWD/target/moon/wasm/cell" "$NORN_CELL_WASM_PARITY_OUT" "$PWD/target/moon/wasm/cell-conformance"
fi
if [[ $mode == all || $mode == --demo ]]; then
  export NORN_CELL_WASM_DEMO="$PWD/target/moon/wasm/cell"
  if [[ $mode == all ]]; then
    with_checks_cache demo cargo test --locked --profile "$profile" -p norn-cell-do --test suites v2_routes:: -- --nocapture
  else
    # Match Cargo's package working directory. Require the actual Bun
    # exchange as well as a passing harness, even if a filter goes stale.
    (cd crates/norn-cell-do && "$host" v2_routes:: --nocapture) | tee "$upstream/demo.log"
    grep -q '^demo: offline .*hosted commit ' "$upstream/demo.log"
  fi
fi
