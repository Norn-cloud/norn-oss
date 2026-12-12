#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
ensure_nextest

# Use the official checksum-pinned prebuilt libduckdb (-O3) instead of compiling
# DuckDB's C++ amalgamation from source.
libduckdb_dir="${DUCKDB_LIB_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/norn-ci/libduckdb-2.0.1}"
if [[ ! -f "$libduckdb_dir/libduckdb.so" || ! -f "$libduckdb_dir/duckdb.h" ]]; then
  bash scripts/ci/install-libduckdb.sh "$libduckdb_dir"
fi
export DUCKDB_LIB_DIR="$libduckdb_dir"
export DUCKDB_INCLUDE_DIR="$libduckdb_dir"
export LD_LIBRARY_PATH="$libduckdb_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
rpath_flag="-C link-arg=-Wl,-rpath,$libduckdb_dir"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:+$CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS }$rpath_flag"

# Verify the default pure-Rust DataFusion analytics engine and daemon first.
cargo check --locked -p norn-cell-do --features datafusion --bin norn-olapd
"${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
  -p norn-olap-datafusion --lib --no-tests fail \
  -E 'test(/^datafusion::/)'

# Verify DuckDB compatibility suites against prebuilt libduckdb.so.
"${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast \
  -p norn-cell --features duckdb --lib --test suites --no-tests fail \
  -E '(binary_id(norn-cell) & (test(/^suites::analytics_engine::/) | test(/^suites::duckdb_transform::/) | test(/^analytics::engine::tests::/))) | (binary_id(norn-cell::suites) & test(/^dataset_laws::/))'
