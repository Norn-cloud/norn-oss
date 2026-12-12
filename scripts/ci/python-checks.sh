#!/usr/bin/env bash
set -euo pipefail
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
source scripts/ci/task-env.sh

# The policy fixtures use only the standard library. Run them alongside
# the affected-plan tests without waiting for the lint tool downloads.
policy_checks() {
  python3 -I -B scripts/ci/test_name_gate.py
  PYTHONPATH="$PWD/sdks/python/regression" python3 -B sdks/python/regression/test_receipt.py
}
lint_python() {
  bash scripts/ci/install-python-tools.sh "$upstream/py-tools"
  "$upstream/py-tools/ruff" check --isolated --select E9,F,B scripts/ci/*.py
  "$upstream/py-tools/ty" check scripts/ci/*.py
}
python_checks() {
  use_jsonschema
  lint_python &
  local lint_pid=$! result=0
  python3 -I -B scripts/ci/test_affected.py || result=$?
  wait "$lint_pid" || result=$?
  return "$result"
}
python_checks &
checks_pid=$!
policy_checks &
policy_pid=$!
status=0
python3 -I -B scripts/ci/name_gate.py tree || status=$?
wait "$policy_pid" || status=$?
wait "$checks_pid" || status=$?
exit "$status"
