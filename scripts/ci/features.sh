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

if [[ -n ${NORN_CI_FEATURES_MODE:-} ]]; then
  features_mode=$NORN_CI_FEATURES_MODE
elif [[ ${GITHUB_EVENT_NAME:-} == pull_request ]]; then
  features_mode=pr
else
  features_mode=full
fi
case "$features_mode" in
  pr|full) ;;
  *)
    echo "NORN_CI_FEATURES_MODE must be pr or full, not '$features_mode'" >&2
    exit 2
    ;;
esac

if [[ $features_mode == pr && -n ${NORN_CI_BASE:-} ]]; then
  base_sha="$(git rev-parse --verify "${NORN_CI_BASE}^{commit}" 2>/dev/null || true)"
  if [[ -n $base_sha ]]; then
    if [[ $run_canonical == true ]]; then
      canonical_diff="$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
        crates/norn-canonical/src/ crates/norn-canonical/Cargo.toml \
        crates/norn-ir/src/ crates/norn-ir/Cargo.toml \
        crates/norn-checker/src/ crates/norn-checker/Cargo.toml \
        crates/norn-ui-checker/src/ crates/norn-ui-checker/Cargo.toml \
        Cargo.toml Cargo.lock scripts/ci/features.sh)"
      if [[ -z $canonical_diff ]]; then
        echo "Canonical feature inputs unchanged on PR; skipping canonical feature matrix"
        run_canonical=false
      fi
    fi
    if [[ $run_datafusion == true ]]; then
      datafusion_diff="$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
        crates/norn-cell/src/analytics/ crates/norn-cell/Cargo.toml \
        crates/norn-cell-do/src/ crates/norn-cell-do/Cargo.toml \
        Cargo.toml Cargo.lock scripts/ci/features.sh)"
      if [[ -z $datafusion_diff ]]; then
        echo "DataFusion feature inputs unchanged on PR; skipping datafusion feature matrix"
        run_datafusion=false
      fi
    fi
  fi
fi

if [[ $run_canonical == true ]]; then
  # Default-feature tests for these crates already run in native-1..2; only run
  # non-default feature combinations here.
  if [[ $features_mode == pr ]]; then
    "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical --features norn-canonical/preserve-order-probe
    cargo check --locked --lib -p norn-checker -p norn-ui-checker --features norn-canonical/preserve-order-probe
    "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-ir --lib --features serde_json/arbitrary_precision
    cargo test --locked --doc -p norn-ir --features serde_json/arbitrary_precision
    cargo check --locked --lib -p norn-checker -p norn-ui-checker --features serde_json/arbitrary_precision
  else
    "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-checker -p norn-ui-checker --features norn-canonical/preserve-order-probe
    "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-ir -p norn-checker -p norn-ui-checker --features serde_json/arbitrary_precision
    cargo test --locked --doc -p norn-ir --features serde_json/arbitrary_precision
  fi
fi

if [[ $run_datafusion == true ]]; then
  # Default pure-Rust OLAP engine (DataFusion) & daemon build check.
  cargo check --locked -p norn-cell-do --features datafusion --bin norn-olapd
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
    -p norn-cell --features datafusion --lib \
    -E 'test(/^analytics::datafusion::/)'
fi
