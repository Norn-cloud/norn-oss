#!/usr/bin/env bash
if [[ ${1:-} == --lint-effect ]]; then
  cd tools/norn-ts || exit
  exec bun run lint:effect
fi

export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export CI=true
export NORN_BIN="$PWD/target/moon/native/norn"
"$NORN_BIN" compile tools/norn-ts/fixtures/core --org org_demo --env dev --out "$upstream/core-artifacts.json"
bun -e 'const artifacts = await Bun.file(process.argv[1]).json(); for (const [id, path] of [["toy.contacts.source", "fixtures/ir/synthetic-contact.source_schema.json"], ["toy.rows", "fixtures/ir/synthetic-rows.mapping.json"]]) { const artifact = artifacts.find((value) => value.artifactId === id); if (!artifact) throw new Error(`missing ${id}`); const expected = JSON.stringify(artifact, null, 2) + "\n"; const actual = await Bun.file(path).text(); if (actual !== expected) throw new Error(`${path} drifted from native norn compile`); }' "$upstream/core-artifacts.json"
"$NORN_BIN" compile tools/norn-ts/fixtures/quickstart --org example --env local --out "$upstream/task.json"
printf "{}\n" > "$upstream/context.json"
"$NORN_BIN" check --artifacts "$upstream/task.json" --context "$upstream/context.json" > "$upstream/check.json"
