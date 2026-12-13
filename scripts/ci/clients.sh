#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
export CI=true
export NORN_BIN="$PWD/target/moon/native/norn"
export NORN_DEV_HOST_BIN="$PWD/target/moon/native/norn-dev-host"
cmp crates/norn-ir/schema/artifact_envelope.schema.json sdks/openapi/norn-ir.schemas.json || {
  echo "Refresh the SDK envelope schema from the canonical IR schema (see sdks/README.md)." >&2
  exit 1
}
# Generate into scratch because concurrent checks read the committed files.
"$NORN_BIN" openapi > "$upstream/norn-api.openapi.json"
diff -u sdks/openapi/norn-api.openapi.json "$upstream/norn-api.openapi.json"
(cd packages/norn-sdk && bun run openapi-typescript "$upstream/norn-api.openapi.json" -o "$upstream/norn-api.ts")
diff -u packages/norn-sdk/src/generated/norn-api.ts "$upstream/norn-api.ts"
# Validation reads the generated spec. The demo reads the checked-in
# copy already compared above and uses its own virtual environments.
validate_spec() {
  if command -v uv > /dev/null 2>&1; then
    uv venv --quiet --python python3 "$upstream/openapi-venv"
    uv pip install --quiet --python "$upstream/openapi-venv/bin/python" openapi-spec-validator==0.9.0
  else
    python3 -m venv "$upstream/openapi-venv"
    "$upstream/openapi-venv/bin/python" -m pip install --disable-pip-version-check --no-input openapi-spec-validator==0.9.0
  fi
  "$upstream/openapi-venv/bin/python" -m openapi_spec_validator "$upstream/norn-api.openapi.json"
}
validate_spec &
validator=$!
status=0
bash sdks/python/run-demo.sh "$upstream/python-client" || status=$?
wait "$validator" || status=$?
exit "$status"
