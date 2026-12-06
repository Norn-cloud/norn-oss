#!/usr/bin/env bash
set -euo pipefail
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
source scripts/ci/task-env.sh

# Scan the committed tree while the independent Python checks bootstrap.
python_checks() {
  use_jsonschema
  bash scripts/ci/install-python-tools.sh "$upstream/py-tools"
  "$upstream/py-tools/ruff" check --isolated --select E9,F,B scripts/ci/*.py
  "$upstream/py-tools/ty" check scripts/ci/*.py
  python3 -I -B scripts/ci/test_name_gate.py
  python3 -I -B scripts/ci/moon_crates.py --check
  python3 -I -B scripts/ci/test_affected.py
  python3 -I -B scripts/ci/test_rust_shards.py
  python3 -I -B scripts/ci/test_runnable_status.py
  bash scripts/ci/ascent-no-clock-dependency-tree.sh --self-test
  PYTHONPATH="$PWD/sdks/python/regression" python3 -B sdks/python/regression/test_receipt.py
}
python_checks &
checks_pid=$!
status=0
python3 -I -B scripts/ci/name_gate.py tree || status=$?
wait "$checks_pid" || status=$?
exit "$status"
