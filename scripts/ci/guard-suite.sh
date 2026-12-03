#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
crates/norn-skeleton-guard/scripts/zen-dependency-tree.sh
cargo fetch --locked
bash scripts/ci/ascent-no-clock-dependency-tree.sh
if [[ ${CI:-} == true || ${GITHUB_ACTIONS:-} == true ]]; then
  : "${NORN_CI_BASE:?guards: NORN_CI_BASE must be set in CI}"
fi
base_ref="${NORN_CI_BASE:-origin/main}"
base_sha="$(git rev-parse --verify "${base_ref}^{commit}")" || {
  printf 'guards: cannot resolve comparison base %s\n' "$base_ref" >&2
  exit 1
}
head_sha="$(git rev-parse --verify HEAD^{commit})"
if [[ $base_sha == "$head_sha" ]]; then
  printf 'guards: comparison base %s resolves to HEAD (%s); refusing self-comparison\n' "$base_ref" "$head_sha" >&2
  exit 1
fi
crates/norn-skeleton-guard/scripts/baseline-shrink-only.sh "$base_sha"
crates/norn-checker/scripts/non-code-literals-shrink-only.sh "$base_sha"
rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
ensure_tool cargo-public-api 0.52.0 cargo-public-api
crates/norn-skeleton-guard/scripts/public-api-boundary.sh nightly-2026-08-18
ensure_tool cargo-deny 0.22.2 cargo-deny
cargo deny --locked check
cargo deny --locked "${guard[@]}" check --config deny.toml
ensure_nextest
"${nextest[@]}" run --locked --ignore-default-filter --no-fail-fast "${guard[@]}"
