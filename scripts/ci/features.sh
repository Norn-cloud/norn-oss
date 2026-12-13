#!/usr/bin/env bash
set -euo pipefail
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
  for pkg in norn-olap-datafusion norn-cell norn-cell-do; do
    if [[ $crates == *" $pkg "* ]]; then
      run_datafusion=true
      break
    fi
  done
fi

if [[ -n ${NORN_CI_FEATURES_MODE:-} ]]; then
  features_mode=$NORN_CI_FEATURES_MODE
elif [[ ${GITHUB_EVENT_NAME:-} == pull_request ]]; then
  features_mode="pr"
else
  features_mode=full
fi
case "$features_mode" in
  pr|ci|full) ;;
  *)
    echo "NORN_CI_FEATURES_MODE must be pr, ci, or full, not '$features_mode'" >&2
    exit 2
    ;;
esac

if [[ $features_mode != full ]]; then
  if [[ $run_canonical == true ]]; then
    echo "Skipping non-default canonical feature matrix in ${features_mode} mode (covered in nightly.yml)" >&2
    run_canonical=false
  fi
  if [[ -n ${NORN_CI_BASE:-} && $run_datafusion == true ]]; then
    base_sha="$(git rev-parse --verify "${NORN_CI_BASE}^{commit}" 2>/dev/null || true)"
    if [[ -n $base_sha ]]; then
      datafusion_diff="$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
        crates/norn-olap-datafusion/ \
        crates/norn-cell/src/analytics/ crates/norn-cell/Cargo.toml \
        crates/norn-cell-do/src/olap.rs crates/norn-cell-do/src/olap/ \
        crates/norn-cell-do/src/olapd.rs crates/norn-cell-do/src/olapd/ \
        crates/norn-cell-do/src/bin/norn-olapd.rs crates/norn-cell-do/src/analytics.rs \
        crates/norn-cell-do/src/lib.rs crates/norn-cell-do/Cargo.toml \
        Cargo.toml Cargo.lock scripts/ci/features.sh)"
      if [[ -z $datafusion_diff ]]; then
        echo "DataFusion feature inputs unchanged; skipping datafusion feature matrix" >&2
        run_datafusion=false
      fi
    fi
  fi
fi

# The PR planner uses the same decision before allocating any worker.
if [[ ${1:-} == --plan ]]; then
  if [[ $run_canonical == true || $run_datafusion == true ]]; then echo run; else echo skip; fi
  exit 0
fi
if [[ ${1:-} == --key ]]; then
  printf 'canonical=%s,datafusion=%s\n' "$run_canonical" "$run_datafusion"
  exit 0
fi

export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
ensure_nextest

if [[ $run_canonical == true ]]; then
  # The arbitrary-precision run includes norn-ir's external decimal corpus.
  prepare_interop
  # Default-feature tests for these crates already run in native-1..2; only run
  # non-default feature combinations here (nightly / full mode).
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-checker -p norn-ui-checker --features norn-canonical/preserve-order-probe
  "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast -p norn-canonical -p norn-ir -p norn-checker -p norn-ui-checker --features serde_json/arbitrary_precision
  cargo test --locked --doc -p norn-ir --features serde_json/arbitrary_precision
fi

if [[ $run_datafusion == true ]]; then
  # Default pure-Rust OLAP engine (DataFusion) & daemon build check.
  with_native_cache datafusion-check cargo check --locked -p norn-cell-do --features datafusion --bin norn-olapd
  with_native_cache datafusion-test "${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
    -p norn-olap-datafusion --lib
fi
