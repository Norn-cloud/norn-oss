#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
use_jsonschema
bash scripts/ci/install-python-tools.sh "$upstream/py-tools"
"$upstream/py-tools/ruff" check --isolated --select E9,F,B \
  scripts/ci/name_gate.py scripts/ci/test_name_gate.py \
  scripts/ci/rust_shards.py scripts/ci/test_rust_shards.py \
  scripts/ci/rivetkit_channel.py scripts/ci/test_rivetkit_channel.py
"$upstream/py-tools/ty" check \
  scripts/ci/name_gate.py scripts/ci/test_name_gate.py \
  scripts/ci/rust_shards.py scripts/ci/test_rust_shards.py \
  scripts/ci/rivetkit_channel.py scripts/ci/test_rivetkit_channel.py
python3 -I scripts/ci/test_name_gate.py
python3 -I scripts/ci/name_gate.py tree
python3 -I scripts/ci/moon_crates.py --check
python3 -I scripts/ci/test_affected.py
python3 -I scripts/ci/test_rust_shards.py
bash scripts/ci/ascent-no-clock-dependency-tree.sh --self-test
PYTHONPATH="$PWD/sdks/python/regression" python3 sdks/python/regression/test_receipt.py
