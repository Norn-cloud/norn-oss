#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
guard_dir="$PWD/crates/norn-skeleton-guard"
guard_target=(--target-dir "$guard_dir/target")
norn_guard="$guard_dir/target/release/norn-guard"
# A matching cache key binds the executable to the guard sources and toolchain.
# A prefix restore only warms dependencies and must rebuild the check.
if [[ ${NORN_GUARD_CACHE_HIT:-false} != true || ! -x $norn_guard ]]; then
  cargo build --locked --release "${guard[@]}" "${guard_target[@]}" --bin norn-guard
fi
"$norn_guard" zen-dependency-tree --root "$PWD"
"$norn_guard" moon-crates --root "$PWD" --check
"$norn_guard" size-budget --root "$PWD"
cargo fetch --locked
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
scope=${NORN_CI_SCOPE:-full}
public_api_changes=
if [[ $scope == affected ]]; then
  public_api_changes=$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
    crates/norn-expr/ vendor/zen/ Cargo.lock Cargo.toml \
    crates/norn-skeleton-guard/src/ci/public_api_boundary.rs)
fi
if [[ $scope != affected || -n $public_api_changes ]]; then
  if ! command -v cargo-public-api >/dev/null 2>&1; then
    bash scripts/ci/install-public-api.sh "$upstream/bin"
    export PATH="$upstream/bin:$PATH"
  fi
  ensure_tool cargo-public-api 0.52.0 cargo-public-api
  rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
  "$norn_guard" public-api-boundary --root "$PWD" --toolchain nightly-2026-08-18
else
  echo "Public API boundary inputs are unchanged"
fi
ensure_tool cargo-deny 0.22.2 cargo-deny
cargo deny --locked check
cargo deny --locked --config "$PWD/deny.toml" "${guard[@]}" check
workspace_status=0
"$norn_guard" check --root "$PWD" --base "$base_sha" || workspace_status=$?
"$norn_guard" report --root "$PWD" --base "$base_sha" --tests || workspace_status=$?

if [[ $scope == affected ]]; then
  merge_base=$(git merge-base "$base_sha" "$head_sha")
  guard_changes=$(git diff --name-only --no-renames "$merge_base" "$head_sha" -- \
    crates/norn-skeleton-guard/src/ \
    crates/norn-skeleton-guard/tests/ \
    crates/norn-skeleton-guard/Cargo.toml \
    crates/norn-skeleton-guard/Cargo.lock)
  if [[ -z $guard_changes ]]; then
    exit "$workspace_status"
  fi
fi
cargo test --locked --no-fail-fast "${guard[@]}" "${guard_target[@]}" -- --skip workspace_guards
exit "$workspace_status"
