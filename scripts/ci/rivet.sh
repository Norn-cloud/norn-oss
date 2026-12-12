#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
bash scripts/ci/task-env.sh gate rivetkit-channel --root "$PWD" --base "${NORN_CI_BASE:-origin/main}" --require-lock
ensure_tool cargo-deny 0.22.2 cargo-deny
(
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
