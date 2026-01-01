#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
ensure_nextest
"${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
  -p norn-cell --features duckdb --lib --test suites \
  -E '(binary_id(norn-cell) & (test(/^suites::analytics_engine::/) | test(/^suites::duckdb_transform::/) | test(/^analytics::engine::tests::/))) | (binary_id(norn-cell::suites) & (test(/^dataset_laws::/) | test(=xpa_dst_harness::layer3_exact_vs_duckdb_olap_differential_parity)))'
