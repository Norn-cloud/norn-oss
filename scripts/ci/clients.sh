#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export CI=true
export NORN_BIN="$PWD/target/moon/native/norn"
export NORN_DEV_HOST_BIN="$PWD/target/moon/native/norn-dev-host"
# The SDK and demo UI typecheck and tests run in `cheap`; the diff below proves
# the regenerated SDK is the committed one those runs checked.
(cd packages/norn-sdk && bun install --frozen-lockfile --backend copyfile)
"$PWD/target/moon/native/norn" openapi > sdks/openapi/norn-api.openapi.json
(cd packages/norn-sdk && bun run generate)
if command -v uv > /dev/null 2>&1; then
  uv venv --quiet --python python3 "$upstream/openapi-venv"
  uv pip install --quiet --python "$upstream/openapi-venv/bin/python" openapi-spec-validator==0.9.0
else
  python3 -m venv "$upstream/openapi-venv"
  "$upstream/openapi-venv/bin/python" -m pip install --disable-pip-version-check --no-input openapi-spec-validator==0.9.0
fi
"$upstream/openapi-venv/bin/python" -m openapi_spec_validator sdks/openapi/norn-api.openapi.json
git diff --exit-code -- sdks/openapi/norn-api.openapi.json packages/norn-sdk/src/generated/norn-api.ts
bash sdks/python/run-demo.sh "$upstream/python-client"
