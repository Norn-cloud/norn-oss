#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
if [[ ! -x scripts/githooks/pre-push ]]; then
  printf '%s\n' 'Cannot install hooks: scripts/githooks/pre-push must be executable.' >&2
  exit 1
fi
# In a linked checkout with per-worktree config, leave sibling worktrees alone.
if [[ $(git config --bool --get extensions.worktreeConfig || true) == true ]]; then
  git config --worktree core.hooksPath scripts/githooks
else
  git config --local core.hooksPath scripts/githooks
fi
