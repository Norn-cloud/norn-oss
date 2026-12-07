#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
source scripts/ci/task-env.sh
export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-upstream-fixtures}"
guard_dir="$PWD/crates/norn-skeleton-guard"
guard_target=(--target-dir "$guard_dir/target")
norn_guard="$guard_dir/target/release/norn-guard"
if [[ ! -x $norn_guard ]]; then
  cargo build --locked --release "${guard[@]}" "${guard_target[@]}" --bin norn-guard
fi
"$norn_guard" rivetkit-channel --root "$PWD" --base "${NORN_CI_BASE:-origin/main}" --require-lock
ensure_tool cargo-deny 0.22.2 cargo-deny
(
  cd crates/norn-cell-rivet
  export CARGO_TARGET_DIR="$CARGO_TARGET_DIR/rivet"
  trap 'rm -rf "$CARGO_TARGET_DIR"' EXIT
  # This workspace has its own lockfile, so the root `cargo deny` never reads it: the
  # crate and feature bans (GEO-1: `h3o/std`) are checked against this graph too.
  cargo deny --locked --config ../../deny.toml check bans
  cargo fmt --check
  if [[ ${GITHUB_EVENT_NAME:-} == pull_request ]]; then
    # On PRs, check the superset `--features conformance` pass once; main pushes run both.
    cargo clippy --locked --all-targets --features conformance -- -D warnings
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --features conformance
    cargo test --locked --features conformance
  else
    cargo clippy --locked --all-targets -- -D warnings
    cargo clippy --locked --all-targets --features conformance -- -D warnings
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --features conformance
    cargo test --locked
    cargo test --locked --features conformance
  fi
)
