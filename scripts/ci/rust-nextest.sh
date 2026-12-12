#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
export PYTHONPYCACHEPREFIX
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
[[ $# -eq 1 ]] || { echo "usage: rust-nextest.sh all|shard-1|shard-2" >&2; exit 2; }
case $1 in
  all|shard-1|shard-2) shard=$1 ;;
  *) echo "unknown test shard: $1" >&2; exit 1 ;;
esac
scope_args=$(python3 scripts/ci/affected.py cargo-args --shard "$shard")
if [[ -z $scope_args ]]; then
  echo "::notice::nextest $shard has no packages in scope; skipping"
  if [[ $shard == all || $shard == shard-1 ]]; then
    mkdir -p "$CARGO_TARGET_DIR/nextest/ci-rest-1"
    printf '<testsuites/>\n' > "$CARGO_TARGET_DIR/nextest/ci-rest-1/junit.xml"
  fi
  exit 0
fi
mapfile -t scope <<< "$scope_args"
selection=("${scope[@]}" --locked --ignore-default-filter)
test_args=()
[[ -z ${NORN_CI_CRATES:-} ]] || { echo "::notice::nextest crates ($shard): $NORN_CI_CRATES"; test_args=(--no-tests=pass); }
ensure_nextest
if [[ $shard == all ]]; then
  # scripts:fixtures has already produced the core and interop inputs.
  export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
else
  prepare_interop
fi
set_compiler_report "$shard"
if [[ $shard == all || $shard == shard-1 ]]; then
  # Keep the report path and ignored-test outcomes used by scripts:runnable-status.
  rm -f -- "$CARGO_TARGET_DIR/nextest/ci-rest-1/junit.xml"
  cargo nextest --profile ci-rest-1 run --no-fail-fast "${test_args[@]}" "${selection[@]}"
else
  cargo nextest --profile ci run --no-fail-fast "${test_args[@]}" "${selection[@]}"
fi
