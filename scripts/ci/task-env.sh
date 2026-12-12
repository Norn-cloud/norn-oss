#!/usr/bin/env bash
# Use a unique file per command, even when the demo runs twice.
set_compiler_report() {
  if [[ -n ${NORN_CI_MBX_REPORTS:-} && -z ${MBX_STATS_REPORT:-} ]]; then
    export MBX_STATS_REPORT="$NORN_CI_MBX_REPORTS/$1.$BASHPID.json"
  fi
}

# mbx 2.0 groups prefetch predictions by lockfile and platform. Clippy, the
# CLI and native oracles share both, but consume different artifact graphs.
# Keep the CLI in the existing namespace. Scope only the child command.
with_checks_cache() {
  local lane=$1
  shift
  local MBX_STATS_REPORT=${MBX_STATS_REPORT:-}
  set_compiler_report "$lane"
  # A PR introducing this split can only read the original cache. Wait
  # for the base branch to carry the corresponding writer before switching.
  local writer=scripts/ci/task-env.sh marker='with_checks_cache() {'
  if [[ $lane == wasm-target ]]; then
    writer=crates/norn-checker-wasm/moon.yml
    marker='with_checks_cache wasm-target'
  elif [[ $lane == wasm-release || $lane == wasm-cell ]]; then
    writer=scripts/ci/wasm-build.sh
    marker='with_checks_cache '
  fi
  if [[ ${NORN_CI_SCOPE:-} == affected && ${MBX_REMOTE_NAMESPACE:-} == norn-oss-checks ]] &&
    ! git grep -q -F "$marker" "${NORN_CI_BASE:?}" -- "$writer" 2>/dev/null; then
    "$@"
  elif [[ ${MBX_REMOTE_NAMESPACE:-} == norn-oss-checks ]]; then
    # The native CLI and demo share a Cargo target. On larger workers,
    # overlap their builds with the two oracles, which have different
    # feature sets. Keep the common target on cold or smaller machines.
    if [[ $lane == cell || $lane == checker ]]; then
      local cpus
      cpus=$(nproc 2>/dev/null || echo 1)
      if [[ $cpus =~ ^[1-9][0-9]*$ ]] && (( cpus >= 8 )); then
        local -x CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/ci-oracles"
        local -x CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-${NORN_CI_AUX_JOBS:-4}}"
      fi
    fi
    MBX_REMOTE_NAMESPACE="norn-oss-checks/$lane" "$@"
  else
    "$@"
  fi
}
# mbx predictions ignore Cargo arguments. Separate auxiliary graphs from
# the primary tests, which keep their existing cache in each workspace.
with_native_cache() (
  local lane=$1 writer=features
  shift
  set_compiler_report "$lane"
  if [[ $lane == rivet-* ]]; then writer=rivet; fi
  if [[ ${MBX_REMOTE_NAMESPACE:-} == norn-oss-native-2 && $lane != rivet-test ]] &&
    { [[ ${NORN_CI_SCOPE:-} != affected ]] ||
      git grep -q -F "with_native_cache $lane " "${NORN_CI_BASE:?}" -- ":(top)scripts/ci/$writer.sh" 2>/dev/null; }; then
    export MBX_REMOTE_NAMESPACE="norn-oss-native-2/$lane"
  fi
  "$@"
)
# Image preparation only needs the function, without a task directory or exit trap.
if [[ ${BASH_SOURCE[0]} != "$0" && ${1:-} == --cache-functions ]]; then return 0; fi

if [[ ${BASH_SOURCE[0]} == "$0" && ${1:-} == gate ]]; then
  shift
  set -euo pipefail
  dir=crates/norn-skeleton-guard
  binary=$dir/target/release/norn-gate
  # The hosted binary may require a newer libc than the worker provides.
  if [[ ${NORN_NATIVE_GATE_HIT:-} == true && -x $binary ]] && "$binary" --help >/dev/null 2>&1; then
    exec "$binary" "$@"
  fi
  exec cargo run --locked --release --manifest-path "$dir/Cargo.toml" --target-dir "$dir/target" --bin norn-gate -- "$@"
fi
if [[ ${BASH_SOURCE[0]} == "$0" && ${1:-} == clippy ]]; then
  shift
  set -euo pipefail
  profile=${1:?expected native, cell-wasm, checker-wasm or fix}
  shift
  flags=(-D warnings)
  case "$profile" in
    checker-wasm) ;;
    native|cell-wasm|fix)
      if [[ $profile == fix ]]; then flags=(); fi
      flags+=(--force-warn clippy::too_many_lines --force-warn clippy::similar_names --force-warn clippy::items_after_statements
        --force-warn clippy::match_wildcard_for_single_variants --force-warn clippy::wildcard_enum_match_arm)
      ;;
    *) echo "unknown Clippy profile: $profile" >&2; exit 2 ;;
  esac
  if [[ $profile == native ]]; then
    with_checks_cache lint cargo clippy "$@" -- "${flags[@]}"
    exit
  fi
  exec cargo clippy "$@" -- "${flags[@]}"
fi
missing_tool() {
  printf '::error::%s %s is required, found %s. CI installs it prebuilt (.github/workflows/ci.yml); scripts/ci/bake-warm-image.sh bakes it into the runner image. Install that release binary; nothing here builds tools from source.\n' "$1" "$2" "${3:-none}" >&2
  exit 1
}
ensure_tool() {
  local crate=$1 version=$2 binary=$3 found
  found=$("$binary" --version 2> /dev/null || true)
  [[ $found == "${4:-$binary} $version" ]] || missing_tool "$crate" "$version" "${found:-none}"
}
ensure_nextest() {
  local found
  found=$(cargo nextest --version 2> /dev/null | head -n 1 || true)
  [[ $found == 'cargo-nextest 0.9.152 '* ]] || missing_tool cargo-nextest 0.9.152 "${found:-none}"
}
upstream=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-moon.XXXXXX")
trap 'rm -rf -- "$upstream" "$PYTHONPYCACHEPREFIX"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
guard=(--manifest-path crates/norn-skeleton-guard/Cargo.toml)
nextest=(cargo nextest --profile ci)

# Only a cache miss runs a test body. Keep extracted files private to
# that task, and share only digest-checked downloads within a CI job.
prepare_interop() {
  export NORN_UPSTREAM_FIXTURE_DIR="${NORN_UPSTREAM_FIXTURE_DIR:-$upstream/interop}"
  local acquire=(python3 scripts/importers/erpnext_runtime.py --output "$NORN_UPSTREAM_FIXTURE_DIR" --interop-only)
  if [[ -n ${RUNNER_TEMP:-} ]] && command -v flock >/dev/null; then
    NORN_INTEROP_CACHE="${NORN_INTEROP_CACHE:-$RUNNER_TEMP/norn-interop-cache}" \
      flock "$RUNNER_TEMP/norn-interop.lock" "${acquire[@]}"
  else
    "${acquire[@]}"
  fi
}

use_jsonschema() {
  command -v uv > /dev/null 2>&1 || missing_tool uv 0.13.10
  [[ -x $upstream/venv/bin/python3 ]] || uv venv --quiet --python python3 "$upstream/venv"
  export PATH="$upstream/venv/bin:$PATH"
  uv pip install --quiet --python "$upstream/venv/bin/python3" jsonschema==4.25.1 PyYAML==6.0.3
}
