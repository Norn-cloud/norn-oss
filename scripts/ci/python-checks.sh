#!/usr/bin/env bash
set -euo pipefail
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
source scripts/ci/task-env.sh
use_jsonschema
bash scripts/ci/install-python-tools.sh "$upstream/py-tools"
"$upstream/py-tools/ruff" check --isolated --select E9,F,B scripts/ci/*.py
"$upstream/py-tools/ty" check scripts/ci/*.py
python3 -I -B scripts/ci/test_name_gate.py
python3 -I -B scripts/ci/name_gate.py tree
python3 -I -B scripts/ci/moon_crates.py --check
python3 -I -B scripts/ci/test_affected.py
python3 -I -B scripts/ci/test_rust_shards.py
bash scripts/ci/ascent-no-clock-dependency-tree.sh --self-test
PYTHONPATH="$PWD/sdks/python/regression" python3 -B sdks/python/regression/test_receipt.py
