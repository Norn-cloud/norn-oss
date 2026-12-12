#!/usr/bin/env bash
# Keep fast admission independent of Bun and the build environment.
domain_smoke() (
  set -euo pipefail
  cli=${NORN_BIN:-norn}
  examples=fixtures/authoring_v2/domain_examples
  catalog=registry/packs/canon/artifacts/canon.Catalog.interface.json
  check_source() {
    "$cli" check --no-cache --org org_demo --env dev --source "$1" --base "$catalog" "${@:2}"
  }
  check_source "$examples/store.ts" --strict-anchoring
  check_source "$examples/review.ts" --strict-anchoring --base "$examples/submission.ts"
)
if [[ ${1:-} == --smoke ]]; then
  domain_smoke
  exit $?
fi
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")" || exit 1
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export CI=true NORN_BIN="$PWD/target/moon/native/norn" NORN_DEV_HOST_BIN="$PWD/target/moon/native/norn-dev-host"
# Runnable status tests compile Rust test targets; in CI they run as
# scripts:runnable-status in native-1 where target/ is already warm.
export NORN_SKIP_RUNNABLE_STATUS="${NORN_SKIP_RUNNABLE_STATUS:-1}"
run_authoring_tests() (
  cd tools/norn-ts
  export LC_ALL=C
  shopt -s nullglob
  tests=(test/*.test.ts)
  (( ${#tests[@]} )) || { echo "no authoring tests discovered" >&2; exit 1; }
  # Start the longer files early so workers take the next file as they finish.
  # On <=4 vCPU runners, cap parallelism to half the cores so subprocess-heavy
  # pack compilation and dev-loop tests do not starve each other's hooks.
  workers=$(bun -e 'const cpus = require("node:os").availableParallelism(); console.log(cpus <= 4 ? Math.max(1, Math.floor(cpus / 2)) : Math.min(8, cpus))')
  printf '%s\n' '{"version":1,"files":{"test/dev-loop.test.ts":90000,"test/fmt.test.ts":60000,"test/registry-packs.test.ts":50000}}' \
    > "$upstream/authoring-timings.json"
  bun test --parallel="$workers" --timings="$upstream/authoring-timings.json" --timeout 60000 \
    --reporter=junit --reporter-outfile="$upstream/authoring.xml" "${tests[@]}"
  python3 - "$upstream/authoring.xml" "${tests[@]}" <<'PYTHON'
import collections
import sys
import xml.etree.ElementTree as ET

report, *files = sys.argv[1:]
expected = collections.Counter(files)
skip_allowed = {"test/engine-alpha.test.ts"}
suites = ET.parse(report).getroot().findall("./testsuite")
actual = collections.Counter(suite.attrib["file"] for suite in suites)
executed = {suite.attrib["file"] for suite in suites
            if any(case.find("skipped") is None for case in suite.iter("testcase"))}
if not expected or actual != expected:
    sys.exit(f"authoring file coverage differs: missing={list(expected - actual)}, extra or repeated={list(actual - expected)}")
idle = sorted(set(expected) - executed - skip_allowed)
if idle:
    sys.exit(f"authoring files ran no tests: {idle}")
PYTHON
)
case ${1:-all} in
  --suite|--dev-host|all) ;;
  *) echo "expected --suite, --dev-host, --smoke or all" >&2; exit 2 ;;
esac
if [[ ${1:-all} != --dev-host ]]; then
  export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
  run_authoring_tests
fi
if [[ ${1:-all} != --suite ]]; then
  bun crates/norn-cell-do/tests/v2_dev_host.ts "$PWD/target/moon/wasm/cell"
fi
