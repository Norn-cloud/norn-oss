#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
[[ $# -ge 1 ]] || { echo "supply nextest shard names: $(python3 scripts/ci/rust_shards.py list | tr '\n' ' ')or all" >&2; exit 2; }
scope_args=$(python3 scripts/ci/affected.py cargo-args)
mapfile -t scope <<< "$scope_args"
empty_shard=()
[[ -z ${NORN_CI_CRATES:-} ]] || { echo "::notice::nextest crates: $NORN_CI_CRATES"; empty_shard=(--no-tests=pass); }
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
ensure_nextest
for shard in "$@"; do
  profile=("${nextest[@]}")
  if [[ $shard == rest-1 ]]; then
    profile=(cargo nextest --profile ci-rest-1)
    rm -f target/nextest/ci-rest-1/junit.xml
  fi
  selection_text=$(python3 scripts/ci/rust_shards.py "$shard" "${scope[@]}")
  if [[ -z $selection_text ]]; then
    echo "::notice::nextest shard $shard has no packages in scope; skipping"
    if [[ $shard == rest-1 ]]; then
      mkdir -p target/nextest/ci-rest-1
      printf '<testsuites/>\n' > target/nextest/ci-rest-1/junit.xml
    fi
    continue
  fi
  mapfile -t selection <<< "$selection_text"
  "${profile[@]}" run --no-fail-fast "${empty_shard[@]}" "${selection[@]}"
done
