#!/usr/bin/env bash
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
    source scripts/ci/checks-cache.sh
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

use_jsonschema() {
  command -v uv > /dev/null 2>&1 || missing_tool uv 0.13.10
  [[ -x $upstream/venv/bin/python3 ]] || uv venv --quiet --python python3 "$upstream/venv"
  export PATH="$upstream/venv/bin:$PATH"
  uv pip install --quiet --python "$upstream/venv/bin/python3" jsonschema==4.25.1 PyYAML==6.0.3
}
