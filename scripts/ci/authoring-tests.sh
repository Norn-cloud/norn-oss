#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export CI=true NORN_BIN="$PWD/target/moon/native/norn" NORN_DEV_HOST_BIN="$PWD/target/moon/native/norn-dev-host"
export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
run_authoring_tests() (
  cd tools/norn-ts
  export LC_ALL=C
  shopt -s nullglob
  tests=(test/*.test.ts)
  (( ${#tests[@]} )) || { echo "no authoring tests discovered" >&2; exit 1; }
  bun test --timeout 60000 --shard=1/4 --reporter=junit --reporter-outfile="$upstream/authoring-1.xml" "${tests[@]}" &
  s1=$!
  bun test --timeout 60000 --shard=2/4 --reporter=junit --reporter-outfile="$upstream/authoring-2.xml" "${tests[@]}" &
  s2=$!
  bun test --timeout 60000 --shard=3/4 --reporter=junit --reporter-outfile="$upstream/authoring-3.xml" "${tests[@]}" &
  s3=$!
  bun test --timeout 60000 --shard=4/4 --reporter=junit --reporter-outfile="$upstream/authoring-4.xml" "${tests[@]}" &
  s4=$!
  status=0
  wait "$s1" || status=1
  wait "$s2" || status=1
  wait "$s3" || status=1
  wait "$s4" || status=1
  (( status == 0 )) || exit "$status"
  python3 - "$upstream" "${tests[@]}" <<'PYTHON'
import collections
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

directory, *files = sys.argv[1:]
expected = collections.Counter(files)
skip_allowed = {"test/engine-alpha.test.ts"}
actual, executed = collections.Counter(), set()
for index in range(1, 5):
    report = Path(directory) / f"authoring-{index}.xml"
    suites = ET.parse(report).getroot().findall("./testsuite")
    if not any(case.find("skipped") is None for suite in suites for case in suite.iter("testcase")):
        sys.exit(f"{report}: no authoring tests executed")
    actual.update(suite.attrib["file"] for suite in suites)
    executed.update(suite.attrib["file"] for suite in suites
                    if any(case.find("skipped") is None for case in suite.iter("testcase")))
if not expected or actual != expected:
    sys.exit(f"authoring shard coverage differs: missing={list(expected - actual)}, extra or repeated={list(actual - expected)}")
idle = sorted(set(expected) - executed - skip_allowed)
if idle:
    sys.exit(f"authoring files ran no tests: {idle}")
PYTHON
)
run_authoring_tests
