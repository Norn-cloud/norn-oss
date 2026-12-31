#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
export EXACT_WORK_OUTPUT="$root/work"
bash scripts/exact-studio.sh operations
if [[ ${1:-} == --shard && $# -ge 2 ]]; then
  shard="$2"
  shift 2
  shard_args=(--shard "$shard" --dir test --prefix test)
  while [[ ${1:-} == --exclude && $# -ge 2 ]]; do
    shard_args+=(--exclude "$2")
    shift 2
  done
  mapfile -t shard_files < <(bun ../../scripts/ci/studio-shards.ts "${shard_args[@]}")
  if (( ${#shard_files[@]} == 0 )); then
    echo "studio shard $shard matched no test files" >&2
    exit 1
  fi
  bun test "${shard_files[@]}" "$@"
else
  bun test "$@"
fi
