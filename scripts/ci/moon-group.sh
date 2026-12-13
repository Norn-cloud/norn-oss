#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
# Runs one CI task group: `core` or a `scripts:<group>` test group. Under
# NORN_CI_SCOPE=full (merge groups, pushes to main, manual runs) that is the whole group;
# under NORN_CI_SCOPE=affected (pull requests) it is the guards plus the targets
# scripts/ci/affected.py reads from Moon's affected detection, with the Rust crates
# narrowed to NORN_CI_CRATES.
group=${1:?supply a task group}
shift
cd "$(git rev-parse --show-toplevel)"
cpus=$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN 2>/dev/null || echo 8)
selection_args=(selection "$group")
# PR shards read the full group cache written on main.
case $group in
  checks-lint|checks-runtime|checks-cell) group=checks ;;
  native-tests|native-aux) group=native-2 ;;
esac
isolate_authoring=false
if [[ $group == checks && $cpus =~ ^[1-4]$ ]]; then
  isolate_authoring=true
  selection_args+=(--expand-checks)
fi
selection=$(python3 scripts/ci/affected.py "${selection_args[@]}")
unset NORN_CI_SELECTION
mapfile -t selection_lines <<< "$selection"
targets=("${selection_lines[@]:1}")
if [[ ${NORN_CI_SCOPE:-full} == affected ]]; then
  # Moon hashes an empty variable differently from an absent one. Match
  # the main writer for workspace runs, preserving explicit scopes and none.
  if [[ -n ${selection_lines[0]} ]]; then
    export NORN_CI_CRATES="${selection_lines[0]}"
  else
    unset NORN_CI_CRATES
  fi
  echo "::notice title=Affected $group::targets: ${targets[*]:-none}; crates: ${NORN_CI_CRATES:-all}"
fi
# Hash the derived feature-matrix decision instead of the per-push base SHA so
# unchanged feature suites hit the Moon cache across pushes.
if [[ $group == native-2 && -z ${NORN_FEATURES_KEY:-} ]]; then
  NORN_FEATURES_KEY="$(bash scripts/ci/features.sh --key)"
  export NORN_FEATURES_KEY
fi
# Choose resource limits only. Selection, target order and cache permissions stay independent.
profile=${NORN_CI_PROFILE:-auto}
if [[ $profile == auto ]]; then
  case ${RUNNER_ENVIRONMENT:-} in
    github-hosted) profile=hosted ;;
    self-hosted) profile=warm ;;
    *)
      profile=local
      if [[ -f $HOME/.local/bin/.norn-ci-warm ]]; then profile=warm; fi
      ;;
  esac
fi
case $profile in
  hosted|warm)
    # Secondary Cargo workspaces run alongside the primary build. Keep their
    # eight-job ceiling, but leave room for that build on smaller machines.
    if [[ $cpus =~ ^[1-9][0-9]*$ ]]; then
      if (( cpus <= 2 )) && [[ $group != core ]]; then
        export MOON_CONCURRENCY="${MOON_CONCURRENCY:-1}"
      elif (( cpus <= 4 )) && [[ $group == checks || $group == native-2 ]]; then
        export MOON_CONCURRENCY="${MOON_CONCURRENCY:-2}"
      fi
      aux_jobs=$((cpus < 2 ? 1 : cpus / 2))
      # A lone Cargo task has no competing build. Its refresh dependency
      # only touches source timestamps.
      case "${targets[*]}" in
        rust:clippy|rust:features|rivet-rust:check|norn-ref:check) aux_jobs=$cpus ;;
      esac
      # native-aux runs only rivet-rust:check alongside datafusion-check (no primary test suite).
      if [[ ${selection_args[1]} == native-aux ]] && (( cpus >= 6 )); then
        aux_jobs=$((cpus - 2))
      fi
      if [[ ${MOON_CONCURRENCY:-} == 1 ]]; then aux_jobs=$cpus; fi
      export NORN_CI_AUX_JOBS="${NORN_CI_AUX_JOBS:-$((aux_jobs > 8 ? 8 : aux_jobs))}"
    fi
    ;;
  local) ;;
  *) echo "NORN_CI_PROFILE must be auto, hosted, warm or local" >&2; exit 2 ;;
esac
echo "CI profile=$profile group=$group cpus=$cpus moon_concurrency=${MOON_CONCURRENCY:-auto} aux_jobs=${NORN_CI_AUX_JOBS:-8}"
rmdir "$PYTHONPYCACHEPREFIX"
if [[ -z ${targets[0]:-} ]]; then
  echo "Nothing in $group is affected by this change"
  exit 0
fi
# The secret scan reads the whole working tree, so it finishes before anything builds into it,
# as scripts:core orders it (runDepsInParallel: false) in a full run.
if [[ ${targets[0]} == scripts:secrets && ${#targets[@]} -gt 1 ]]; then
  moon run scripts:secrets "$@"
  targets=("${targets[@]:1}")
fi
if [[ -z ${UV_CACHE_DIR:-} && -d $HOME/.local/share/norn-ci/uv ]]; then
  export UV_CACHE_DIR="$HOME/.local/share/norn-ci/uv"
fi
mbx_data_dir="${XDG_DATA_HOME:-$HOME/.local/share}/mbx"
# Activate mbx compiler cache when an R2/S3 remote is configured OR when a
# pre-warmed local mbx artifact cache already exists on the runner image.
if [[ -z ${MBX_CACHE_DIR:-} && -d $HOME/.local/share/norn-ci/mbx ]]; then
  export MBX_CACHE_DIR="$HOME/.local/share/norn-ci/mbx"
fi
mbx_cache_dir="${MBX_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/mbx}"
mbx_has_remote=0
if [[ -n ${NORN_MBX_BUCKET:-} && -n ${NORN_MBX_ENDPOINT:-} && -n ${AWS_ACCESS_KEY_ID:-} && -n ${AWS_SECRET_ACCESS_KEY:-} ]]; then
  mbx_has_remote=1
fi
if { ((mbx_has_remote)) || [[ -d $mbx_cache_dir ]]; } && command -v mbx > /dev/null 2>&1; then
  if ((mbx_has_remote)); then
    export MBX_REMOTE_URL="s3://${NORN_MBX_BUCKET}/mbx-oss"
    export MBX_REMOTE_NAMESPACE="norn-oss-${group}"
    export MBX_REMOTE_MODE="${NORN_MBX_MODE:-read-only}"
    export MBX_REMOTE_S3_ENDPOINT="${NORN_MBX_ENDPOINT}"
    export MBX_REMOTE_S3_REGION="auto"
    export MBX_REMOTE_S3_FORCE_PATH_STYLE="true"
    export AWS_EC2_METADATA_DISABLED="true"
  fi
  export MBX_TARGET_VIEWS="false"
  unset CARGO_INCREMENTAL
  export MBX_GC_MIN_FREE_SIZE="4GiB"
  # mbx 2.0 also uses max_size as the session download limit. Speculative
  # prefetch stops at half, reserving the remainder for requested restores.
  case "$profile:$group" in
    warm:*) cache_limit=24GiB ;;
    *:native-1) cache_limit=12GiB ;;
    *:checks) cache_limit=16GiB ;;
    *) cache_limit=20GiB ;;
  esac
  export MBX_GC_MAX_SIZE="${MBX_GC_MAX_SIZE:-$cache_limit}"
  echo "mbx retention=$MBX_GC_MAX_SIZE min_free=$MBX_GC_MIN_FREE_SIZE"
  export MBX_DISPLAY="plain"
  export MBX_SUMMARY="short"
  # mbx treats `-C linker-features=-lld` as an unmodeled codegen flag and
  # bypasses caching for every native x86_64-unknown-linux-gnu unit. Strip the
  # mold override so Rust 1.100 uses its built-in rust-lld linker (fast, no
  # clang requirement, does not affect wasm32 targets, and fully cached by mbx).
  if [[ -n ${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:-} ]]; then
    cleaned="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS//-C linker-features=-lld/}"
    cleaned="${cleaned//-C link-arg=-fuse-ld=mold/}"
    cleaned="${cleaned#"${cleaned%%[![:space:]]*}"}"
    cleaned="${cleaned%"${cleaned##*[![:space:]]}"}"
    if [[ -n $cleaned ]]; then
      export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$cleaned"
    else
      unset CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
    fi
  fi
  mbx setup --yes > /dev/null
  mbx_shim_dir="$mbx_data_dir/bin"
  if [[ -x "$mbx_shim_dir/cargo" ]]; then
    export PATH="$mbx_shim_dir:$PATH"
    export CARGO="$mbx_shim_dir/cargo"
    # mbx cannot reuse incremental state for optimized test crates with
    # local ThinLTO. Cargo's "off" disables it even above opt-level zero.
    export CARGO_PROFILE_TEST_LTO="${CARGO_PROFILE_TEST_LTO:-off}"
    export MBX_SHARED_INCREMENTAL="${MBX_SHARED_INCREMENTAL:-true}"
    if ((mbx_has_remote)); then
      echo "::notice title=mbx remote cache::enabled (mode=$MBX_REMOTE_MODE, namespace=$MBX_REMOTE_NAMESPACE)"
    else
      echo "::notice title=mbx local cache::enabled (pre-warmed dir=$mbx_cache_dir)"
    fi
  fi
fi
run_moon() {
  local result=0
  local -x NORN_CI_MBX_REPORTS=""
  if [[ -n ${GITHUB_STEP_SUMMARY:-} && ( $group == checks || $group == native-[12] ) ]]; then
    # Use a fresh directory per pass. Restored Moon logs contain the
    # original build's downloads, which do not belong to this run.
    NORN_CI_MBX_REPORTS=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-mbx.XXXXXX")
  fi
  if [[ ${selection_args[1]} == checks-lint && -n ${GITHUB_ACTIONS:-} ]]; then
    # Keep streaming warnings, but repeat the first errors after parallel output.
    moon run "$@" 2>&1 | awk '
      { print; fflush() }
      /[|] error(\[|:)/ { remaining=4 }
      remaining > 0 && count < 32 { errors[++count]=$0; remaining-- }
      END { for (i=1; i<=count; i++) print "diagnostic | " errors[i] }
    ' || result=$?
  else
    moon run "$@" || result=$?
  fi
  if [[ -n ${GITHUB_STEP_SUMMARY:-} && -f .moon/cache/runReport.json ]]; then
    python3 -I scripts/ci/affected.py task-times >> "$GITHUB_STEP_SUMMARY" ||
      echo "::notice::Moon timing report unavailable"
  fi
  if [[ -n $NORN_CI_MBX_REPORTS ]]; then rm -rf -- "$NORN_CI_MBX_REPORTS"; fi
  return "$result"
}
# The release matrix needs every documented package even on an affected run.
# Run the producer first so the consumer reads the freshly restored or written report.
if [[ $group == native-1 && " ${targets[*]} " == *" scripts:runnable-status "* ]]; then
  # cargo-args already partitions the workspace. An unrestricted first
  # shard matches main's cache key and retains nextest's no-tests failure.
  unset NORN_CI_CRATES
  # A missed gate binary otherwise adds a serial release build after
  # nextest. Both builds depend on refresh and use separate Cargo targets.
  if [[ $profile == warm && ${NORN_NATIVE_GATE_HIT:-} != true &&
        ${MOON_CONCURRENCY:-} != 1 && $cpus =~ ^[1-9][0-9]*$ ]] && (( cpus >= 8 )); then
    run_moon rust:tests-1 scripts:prepare-gate "$@"
    # The helper checks executability and probes the binary again before use.
    export NORN_NATIVE_GATE_HIT=true
  else
    run_moon rust:tests-1 "$@"
  fi
  run_moon scripts:runnable-status "$@"
  exit
fi
# On low-core runners, running authoring:suite alongside heavy Rust/Wasm builds
# in `checks` starves subprocess-heavy authoring hooks (such as pack compilation).
# Run the remaining checks targets first, then give authoring:suite the runner alone.
if [[ $isolate_authoring == true && " ${targets[*]} " == *" authoring:suite "* && ${#targets[@]} -gt 1 ]]; then
  other_targets=()
  for target in "${targets[@]}"; do
    [[ $target == authoring:suite ]] || other_targets+=("$target")
  done
  # Share native and WASM producers with parity and clients, even on a cold
  # read-only cache. Only the test body runs alone. Never reuse a result
  # hashed without its dependencies or publish one under that reduced key.
  run_moon "${other_targets[@]}" authoring:prepare "$@"
  run_moon authoring:suite --upstream none --cache off "$@"
  exit
fi
run_moon "${targets[@]}" "$@"
