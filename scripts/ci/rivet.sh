#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
ensure_tool cargo-deny 0.22.2 cargo-deny
gate_cmd=(bash scripts/ci/task-env.sh gate rivetkit-channel --root "$PWD" --base "${NORN_CI_BASE:-origin/main}" --require-lock)
gate_pid=""
gate_log=""
cleanup_rivet_env() {
  if [[ -n ${gate_pid:-} ]]; then
    kill "$gate_pid" 2>/dev/null || true
    wait "$gate_pid" 2>/dev/null || true
  fi
  rm -rf -- "$upstream" "$PYTHONPYCACHEPREFIX"
}
trap cleanup_rivet_env EXIT
if [[ ${NORN_NATIVE_GATE_HIT:-} == true && -x crates/norn-skeleton-guard/target/release/norn-gate ]]; then
  "${gate_cmd[@]}"
else
  # Overlap an uncached release build of norn-gate with the independent Rivet checks.
  gate_log="$upstream/rivet-gate.log"
  CARGO_BUILD_JOBS=2 "${gate_cmd[@]}" >"$gate_log" 2>&1 &
  gate_pid=$!
fi
rivet_status=0
set +e
(
  set -euo pipefail
  cd crates/norn-cell-rivet
  export CARGO_TARGET_DIR="$CARGO_TARGET_DIR/rivet"
  trap 'rm -rf "$CARGO_TARGET_DIR"' EXIT
  # This workspace has its own lockfile, so the root `cargo deny` never reads it: the
  # crate and feature bans (GEO-1: `h3o/std`) are checked against this graph too.
  cargo deny --locked --config ../../deny.toml check bans
  cargo fmt --check
  # PRs run the conformance superset. Main also seeds default features.
  run_action() {
    case "$action" in
      clippy) with_native_cache rivet-clippy cargo clippy --locked --all-targets "$@" -- -D warnings ;;
      doc) RUSTDOCFLAGS="-D warnings" with_native_cache rivet-doc cargo doc --locked --no-deps "$@" ;;
      test) with_native_cache rivet-test cargo test --locked "$@" ;;
    esac
  }
  for action in clippy doc test; do
    if [[ ${GITHUB_EVENT_NAME:-} != pull_request ]]; then run_action; fi
    run_action --features conformance
  done
)
rivet_status=$?
set -e
gate_status=0
if [[ -n $gate_pid ]]; then
  wait "$gate_pid" || gate_status=$?
  gate_pid=""
  cat "$gate_log"
fi
if (( rivet_status != 0 )); then exit "$rivet_status"; fi
exit "$gate_status"
