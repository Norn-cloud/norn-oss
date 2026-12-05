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
scope=${NORN_CI_SCOPE:-full}
public_api_changes=
if [[ $scope == affected ]]; then
  public_api_changes=$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
    crates/norn-expr/ crates/norn-decisions/ vendor/zen/ Cargo.lock Cargo.toml \
    crates/norn-skeleton-guard/scripts/public-api-boundary.sh)
fi
if [[ $scope != affected || -n $public_api_changes ]]; then
  if ! command -v cargo-public-api >/dev/null 2>&1; then
    bash scripts/ci/install-public-api.sh "$upstream/bin"
    export PATH="$upstream/bin:$PATH"
  fi
  ensure_tool cargo-public-api 0.52.0 cargo-public-api
  rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
  crates/norn-skeleton-guard/scripts/public-api-boundary.sh nightly-2026-08-18
else
  echo "Public API boundary inputs are unchanged"
fi
ensure_tool cargo-deny 0.22.2 cargo-deny
cargo deny --locked check
cargo deny --locked --config "$PWD/deny.toml" "${guard[@]}" check
guard_dir="$PWD/crates/norn-skeleton-guard"
guard_target=(--target-dir "$guard_dir/target")
workspace_check="$guard_dir/target/workspace-check"
# A matching cache key binds the executable to the guard sources and toolchain.
# A prefix restore only warms dependencies and must rebuild the check.
if [[ ${NORN_GUARD_CACHE_HIT:-false} != true || ! -x $workspace_check ]]; then
  executable=$(cargo test --locked --release "${guard[@]}" "${guard_target[@]}" \
    --test workspace --no-run --message-format=json | python3 -I -c '
import json
import sys

paths = []
for line in sys.stdin:
    event = json.loads(line)
    if event["reason"] == "compiler-message":
        print(event["message"]["rendered"] or event["message"]["message"], file=sys.stderr)
    if event.get("executable") and event["target"]["name"] == "workspace":
        paths.append(event["executable"])
if len(paths) != 1:
    sys.exit("expected exactly one workspace check executable")
print(paths[0])
')
  install -m 755 "$executable" "$workspace_check"
fi
workspace_status=0
(cd "$guard_dir" && "$workspace_check") || workspace_status=$?

if [[ $scope == affected ]]; then
  merge_base=$(git merge-base "$base_sha" "$head_sha")
  guard_changes=$(git diff --name-only --no-renames "$merge_base" "$head_sha" -- crates/norn-skeleton-guard/)
  if [[ -z $guard_changes ]]; then
    exit "$workspace_status"
  fi
fi
cargo test --locked --no-fail-fast "${guard[@]}" "${guard_target[@]}"
exit "$workspace_status"
