#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
if [[ ! -x scripts/githooks/pre-push ]]; then
  printf '%s\n' 'Cannot install hooks: scripts/githooks/pre-push must be executable.' >&2
  exit 1
fi
git config core.hooksPath scripts/githooks
