#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
ensure_nextest

crates=" ${NORN_CI_CRATES:-} "
run_canonical=false
run_datafusion=false
if [[ -z ${NORN_CI_CRATES:-} ]]; then
  run_canonical=true
  run_datafusion=true
elif [[ ${NORN_CI_CRATES} != "none" ]]; then
  for pkg in norn-canonical norn-ir norn-checker norn-ui-checker; do
    if [[ $crates == *" $pkg "* ]]; then
      run_canonical=true
      break
    fi
  done
  for pkg in norn-cell norn-cell-do; do
    if [[ $crates == *" $pkg "* ]]; then
      run_datafusion=true
      break
    fi
  done
fi

if [[ $run_canonical == true ]]; then
  # Default-feature tests for these crates already run in native-1..2; only run
  # non-default feature combinations here.
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-checker -p norn-ui-checker --features norn-canonical/preserve-order-probe
  if [[ ${GITHUB_ACTIONS:-} == true ]]; then
    rm -rf target/debug
  fi
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-ir -p norn-checker -p norn-ui-checker --features serde_json/arbitrary_precision
  cargo test --locked --doc -p norn-ir --features serde_json/arbitrary_precision
fi

if [[ $run_datafusion == true ]]; then
  if [[ ${GITHUB_ACTIONS:-} == true ]]; then
    rm -rf target/debug
  fi
  # Default pure-Rust OLAP engine (DataFusion) & daemon build check.
  cargo check --locked -p norn-cell-do --features datafusion --bin norn-olapd
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
    -p norn-cell --features datafusion --lib \
    -E 'test(/^analytics::datafusion::/)'
fi
if [[ ${GITHUB_ACTIONS:-} == true ]]; then
  rm -rf target/debug
fi
