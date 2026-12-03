#!/usr/bin/env bash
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
