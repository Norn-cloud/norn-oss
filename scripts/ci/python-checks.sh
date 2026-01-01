#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
use_jsonschema
python3 -I scripts/ci/test_name_gate.py
python3 -I scripts/ci/name_gate.py tree
python3 -I scripts/ci/moon_crates.py --check
python3 -I scripts/ci/test_affected.py
python3 -I scripts/ci/test_rust_shards.py
bash scripts/ci/ascent-no-clock-dependency-tree.sh --self-test
PYTHONPATH="$PWD/sdks/python/regression" python3 sdks/python/regression/test_receipt.py
PYTHONPATH="$PWD/tools/norn-py" python3 -m unittest discover -s tools/norn-py/tests -t tools/norn-py/tests
python3 tools/norn-py/run_tests.py
