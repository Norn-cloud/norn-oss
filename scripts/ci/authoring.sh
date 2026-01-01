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
export NORN_CHECKER_WASM_PKG="$PWD/target/moon/wasm/checker"
"$NORN_BIN" compile tools/norn-ts/fixtures/core --org org_demo --env dev --out "$upstream/core-artifacts.json"
bun -e 'const artifacts = await Bun.file(process.argv[1]).json(); for (const [id, path] of [["toy.contacts.source", "fixtures/ir/synthetic-contact.source_schema.json"], ["toy.rows", "fixtures/ir/synthetic-rows.mapping.json"]]) { const artifact = artifacts.find((value) => value.artifactId === id); if (!artifact) throw new Error(`missing ${id}`); const expected = JSON.stringify(artifact, null, 2) + "\n"; const actual = await Bun.file(path).text(); if (actual !== expected) throw new Error(`${path} drifted from native norn compile`); }' "$upstream/core-artifacts.json"
"$NORN_BIN" compile tools/norn-ts/fixtures/quickstart --org example --env local --out "$upstream/task.json"
printf "{}\n" > "$upstream/context.json"
"$NORN_BIN" check --artifacts "$upstream/task.json" --context "$upstream/context.json" > "$upstream/check.json"
runnable_docs_raw=$(
  python3 - docs/authoring/runnable/status.md <<'PY'
import pathlib, re, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
commands = [cmd for cmd in re.findall(r"`([^`]+)`", text) if re.match(r"^cargo\s+test(?:\s|$)", cmd)]
if not commands:
    sys.exit(f"integration-authoring: no runnable-docs release tests found in {path}")
pattern = re.compile(r"^cargo test --locked -p ([a-z0-9-]+) (?:(--lib)|--test ([a-z0-9_]+)) [a-z_:]+ -- --exact$")
pairs = set()
for cmd in commands:
    match = pattern.fullmatch(cmd)
    if not match:
        sys.exit(f"integration-authoring: unsupported runnable-docs cargo test command in {path}: {cmd}")
    pairs.add((match.group(1), "--lib", "") if match.group(2) else (match.group(1), "--test", match.group(3)))
for pkg, flag, target in sorted(pairs):
    print(f"{pkg}\t{flag}\t{target}")
PY
)
while IFS=$'\t' read -r pkg flag target; do
  [[ -n $pkg ]] || continue
  if [[ -n $target ]]; then
    cargo test --locked --no-run -p "$pkg" "$flag" "$target"
  else
    cargo test --locked --no-run -p "$pkg" "$flag"
  fi
done <<< "$runnable_docs_raw"
python3 tools/norn-py/run_tests.py
