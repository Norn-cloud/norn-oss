#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
export PYTHONPYCACHEPREFIX="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")"
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
set -euo pipefail
# Runs one CI task group: `core` or a `scripts:<group>` test group. Under
# NORN_CI_SCOPE=full (merge groups, pushes to main, manual runs) that is the whole group;
# under NORN_CI_SCOPE=affected (pull requests) it is the guards plus the targets
# scripts/ci/affected.py reads from Moon's affected detection, with the Rust crates
# narrowed to NORN_CI_CRATES.
group=${1:?supply a task group}
shift
cd "$(git rev-parse --show-toplevel)"
selection=$(python3 scripts/ci/affected.py selection "$group")
mapfile -t selection_lines <<< "$selection"
targets=("${selection_lines[@]:1}")
if [[ ${NORN_CI_SCOPE:-full} == affected ]]; then
  NORN_CI_CRATES=${selection_lines[0]}
  export NORN_CI_CRATES
  echo "::notice title=Affected $group::targets: ${targets[*]:-none}; crates: ${NORN_CI_CRATES:-all}"
fi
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
# The checks graph overlaps native, WASM and Rivet Cargo builds. Leave each
# build a share of the runner instead of giving every Cargo process all CPUs.
if [[ $group == checks && -z ${CARGO_BUILD_JOBS:-} ]]; then
  cpus=$(getconf _NPROCESSORS_ONLN)
  export CARGO_BUILD_JOBS=$(( (cpus + 2) / 3 ))
fi
# Activate mbx remote compiler cache only when an R2/S3 remote is configured.
# Without a remote store, ephemeral runners would only pay the cold-store overhead.
if [[ -n ${NORN_MBX_BUCKET:-} && -n ${NORN_MBX_ENDPOINT:-} && -n ${AWS_ACCESS_KEY_ID:-} && -n ${AWS_SECRET_ACCESS_KEY:-} ]] \
  && command -v mbx > /dev/null 2>&1; then
  export MBX_REMOTE_URL="s3://${NORN_MBX_BUCKET}/mbx-oss"
  export MBX_REMOTE_NAMESPACE="norn-oss"
  export MBX_REMOTE_MODE="${NORN_MBX_MODE:-read-only}"
  export MBX_REMOTE_S3_ENDPOINT="${NORN_MBX_ENDPOINT}"
  export MBX_REMOTE_S3_REGION="auto"
  export MBX_REMOTE_S3_FORCE_PATH_STYLE="true"
  export AWS_EC2_METADATA_DISABLED="true"
  export MBX_TARGET_VIEWS="false"
  unset CARGO_INCREMENTAL
  if [[ $group == checks ]]; then
    export MBX_GC_MAX_SIZE="6GiB"
  else
    export MBX_GC_MAX_SIZE="8GiB"
  fi
  export MBX_GC_MIN_FREE_SIZE="4GiB"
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
  mbx_shim_dir="${XDG_DATA_HOME:-$HOME/.local/share}/mbx/bin"
  if [[ -x "$mbx_shim_dir/cargo" ]]; then
    export PATH="$mbx_shim_dir:$PATH"
    export CARGO="$mbx_shim_dir/cargo"
    echo "::notice title=mbx remote cache::enabled (mode=$MBX_REMOTE_MODE, namespace=$MBX_REMOTE_NAMESPACE)"
  fi
fi
# In native-1, run targets in order (rust:tests-1 before scripts:runnable-status)
# so the status check reuses already-built test artifacts in target/, matching
# scripts:native-1 (runDepsInParallel: false) in a full run.
if [[ $group == native-1 && ${#targets[@]} -gt 1 ]]; then
  for target in "${targets[@]}"; do
    moon run "$target" "$@"
  done
  exit 0
fi
exec moon run "${targets[@]}" "$@"
