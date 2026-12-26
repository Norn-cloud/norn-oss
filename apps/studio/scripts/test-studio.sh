#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
export EXACT_WORK_OUTPUT="$root/work"
bash scripts/exact-studio.sh operations
bun test "$@"
