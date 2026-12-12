#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-${root}/target}"
engine="${NORN_WASM_ENGINE:-0}"
crate=norn-checker-wasm lib=norn_checker_wasm profile=wasm-release opt=s
if [[ "${NORN_WASM_TARGET:-checker}" == "cell" ]]; then
  crate=norn-cell-wasm lib=norn_cell_wasm profile=wasm-cell opt=z
  name="norn_cell_wasm" package="@norn/cell-wasm" features=()
  description="Norn browser local cell: the v2 preflight over a pinned snapshot; it never issues a receipt"
  stamp_name=cell-clean
  out="${1:-${target_dir}/norn-cell-wasm/pkg}"
elif [[ "${NORN_WASM_TARGET:-checker}" == "cell-conformance" ]]; then
  crate=norn-cell-wasm lib=norn_cell_wasm profile=wasm-cell opt=z
  name="norn_cell_wasm" package="@norn/cell-wasm-conformance" features=(--features conformance)
  description="Test-only build of the Norn browser local cell with the conformance export for the native/WASM parity run"
  stamp_name=cell-conformance-clean
  out="${1:-${target_dir}/norn-cell-wasm/conformance}"
elif [[ "${engine}" == "1" ]]; then
  name="norn_engine_wasm" package="@norn/checker-engine" features=(--no-default-features)
  description="The ZEN engine alone: the checker ABI evaluateExpression, the same function as @norn/checker-wasm"
  stamp_name="engine-clean"
  out="${1:-${target_dir}/norn-checker-wasm/engine}"
else
  name="norn_checker_wasm" package="@norn/checker-wasm" features=()
  description="Norn checker ABI (norn-checker-abi/1): JSON-in/JSON-out, byte-identical to the native checker"
  stamp_name=pkg-clean
  out="${1:-${target_dir}/norn-checker-wasm/pkg}"
fi
wasm_manifest="${root}/crates/${crate}/Cargo.toml"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "${wasm_manifest}" | head -n1)"
wasm_bindgen_pin="$(sed -n 's/^wasm-bindgen = "=\([^"]*\)"$/\1/p' "${wasm_manifest}")"

if [[ -z "${wasm_bindgen_pin}" ]]; then
  echo "error: no exact wasm-bindgen pin found in ${wasm_manifest}" >&2
  exit 1
fi
if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "error: wasm-bindgen CLI ${wasm_bindgen_pin} is required but was not found on PATH" >&2
  exit 1
fi
cli_version="$(wasm-bindgen --version)"
expected_cli_version="wasm-bindgen ${wasm_bindgen_pin}"
if [[ "${cli_version}" != "${expected_cli_version}" ]]; then
  echo "error: ${cli_version} does not match the Cargo.toml pin (${expected_cli_version})" >&2
  exit 1
fi

cargo rustc --locked -p "${crate}" --lib "${features[@]}" \
  --target wasm32-unknown-unknown --profile "${profile}" --crate-type cdylib \
  --manifest-path "${root}/Cargo.toml"

wasm="${target_dir}/wasm32-unknown-unknown/${profile}/${lib}.wasm"
rm -f "${target_dir}/norn-checker-wasm/.${stamp_name}"
mkdir -p "${out}"
wasm-bindgen "${wasm}" --target web --out-dir "${out}" --out-name "${name}" \
  --remove-producers-section

cat > "${out}/package.json" <<JSON
{
  "name": "${package}",
  "version": "${version}",
  "description": "${description}",
  "type": "module",
  "main": "${name}.js",
  "module": "${name}.js",
  "types": "${name}.d.ts",
  "files": [
    "${name}.js",
    "${name}.d.ts",
    "${name}_bg.wasm",
    "${name}_bg.wasm.d.ts",
    "SIZE.txt"
  ],
  "sideEffects": false,
  "private": true
}
JSON

run_wasm_opt() {
  if [[ "$(uname -sm)" == "Linux x86_64" ]]; then
    local cache_dir="${CARGO_HOME:-$HOME/.cargo}/bin"
    local cached="${cache_dir}/wasm-opt-132"
    if [[ ! -x "${cached}" ]] || ! "${cached}" --version 2>/dev/null | grep -qE '^wasm-opt version 132([^0-9]|$)'; then
      mkdir -p "${cache_dir}"
      (
        stage="$(mktemp -d "${cache_dir}/.wasm-opt-132.XXXXXX")"
        trap 'rm -rf -- "${stage}"' EXIT INT TERM
        archive="${stage}/binaryen-version_132-x86_64-linux.tar.gz"
        curl -fsSL --retry 3 -o "${archive}" \
          "https://github.com/WebAssembly/binaryen/releases/download/version_132/binaryen-version_132-x86_64-linux.tar.gz"
        printf '%s  %s\n' "195ddc94f9bc89f45abdabb0b9eea86023d727ba90eac8b35b80f2544fc30572" "${archive}" | sha256sum -c --quiet -
        tar -xzf "${archive}" -C "${stage}" binaryen-version_132/bin/wasm-opt
        "${stage}/binaryen-version_132/bin/wasm-opt" --version | grep -qE '^wasm-opt version 132([^0-9]|$)'
        mv -fT "${stage}/binaryen-version_132/bin/wasm-opt" "${cached}"
      )
    fi
    "${cached}" "$@"
  else
    npx --yes -p binaryen@132.0.0 wasm-opt "$@"
  fi
}

bg="${out}/${name}_bg.wasm"
# wasm-opt -Oz after wasm-bindgen (binaryen, exact pin; NORN_WASM_OPT=0 skips it). It keeps the
# module's behaviour: the native-vs-wasm parity suite runs on the optimized package.
bindgen_bytes="$(wc -c < "${bg}" | tr -d ' ')"
bindgen_gzip_bytes="$(gzip -9 -n -c "${bg}" | wc -c | tr -d ' ')"
wasm_opt="none"
if [[ "${NORN_WASM_OPT:-1}" != "0" ]]; then
  run_wasm_opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int \
    --enable-sign-ext --enable-mutable-globals --enable-reference-types --enable-multivalue \
    "${bg}" -o "${bg}.opt"
  mv "${bg}.opt" "${bg}"
  wasm_opt="binaryen 132.0.0 wasm-opt -Oz"
  raw_bytes="$(wc -c < "${bg}" | tr -d ' ')"
  gzip_bytes="$(gzip -9 -n -c "${bg}" | wc -c | tr -d ' ')"
else
  raw_bytes=$bindgen_bytes
  gzip_bytes=$bindgen_gzip_bytes
fi
js_bytes="$(wc -c < "${out}/${name}.js" | tr -d ' ')"
raw_sha256="$(sha256sum < "${wasm}" | cut -d' ' -f1)"
bg_sha256="$(sha256sum < "${bg}" | cut -d' ' -f1)"
js_sha256="$(sha256sum < "${out}/${name}.js" | cut -d' ' -f1)"
{
  lto=${CARGO_PROFILE_WASM_RELEASE_LTO:-true}
  units=${CARGO_PROFILE_WASM_RELEASE_CODEGEN_UNITS:-1}
  if [[ $profile == wasm-cell ]]; then
    lto=${CARGO_PROFILE_WASM_CELL_LTO:-$lto}
    units=${CARGO_PROFILE_WASM_CELL_CODEGEN_UNITS:-$units}
  fi
  echo "${package} ${version} size report (profile ${profile}: opt-level=${opt}, lto=${lto}, codegen-units=${units}; wasm-opt: ${wasm_opt})"
  echo "${name}_bg.wasm: ${raw_bytes} bytes (gzip -9: ${gzip_bytes} bytes)"
  echo "before wasm-opt:           ${bindgen_bytes} bytes (gzip -9: ${bindgen_gzip_bytes} bytes)"
  echo "${name}.js:      ${js_bytes} bytes"
  echo "raw WASM SHA-256:           ${raw_sha256}"
  echo "generated WASM SHA-256:     ${bg_sha256}"
  echo "generated JS SHA-256:       ${js_sha256}"
} | tee "${out}/SIZE.txt"
echo "package: ${out}"
