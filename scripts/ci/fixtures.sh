#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
export PYTHONPYCACHEPREFIX
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
mkdir -p "$NORN_UPSTREAM_FIXTURE_DIR"
# The Moon fixtures task has already joined the interop producer.
if [[ ${1:-} != --core-only ]]; then
  python3 scripts/importers/erpnext_runtime.py --output "$NORN_UPSTREAM_FIXTURE_DIR" --interop-only
  if [[ ${1:-} == --interop-only ]]; then exit 0; fi
fi
target/moon/cli/norn compile tools/norn-ts/fixtures/core --org org_demo --env dev --out "$NORN_UPSTREAM_FIXTURE_DIR/core-artifacts.json"
