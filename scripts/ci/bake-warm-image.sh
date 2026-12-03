#!/usr/bin/env bash
set -euo pipefail
usage() {
  echo "usage: NORN_VM_CLI=<runner VM CLI> bake-warm-image.sh --from <base snapshot> [--name norn-ci-warm] [--type default] [--verification-tools <dir holding bootstrap-verification-tools.sh and check-verification-tools.sh>]" >&2
  exit 2
}
cli=${NORN_VM_CLI:-}
from="" name=norn-ci-warm type=default verification=""
while (($#)); do
  case $1 in
    --from) from=${2:?}; shift 2 ;;
    --name) name=${2:?}; shift 2 ;;
    --type) type=${2:?}; shift 2 ;;
    --verification-tools) verification=${2:?}; shift 2 ;;
    *) usage ;;
  esac
done
[[ -n $cli && -n $from ]] || usage
command -v jq > /dev/null || { echo "bake: jq is required" >&2; exit 1; }
root=$(git rev-parse --show-toplevel)
stage=$(mktemp -d)
vm=""
cleanup() {
  if [[ -n $vm ]]; then
    "$cli" delete --yes "$vm" > /dev/null || echo "bake: could not delete $vm; delete it by hand" >&2
  fi
  rm -rf -- "$stage"
}
trap cleanup EXIT

mkdir -p "$stage/bake/scripts/ci" "$stage/bake/src"
cp "$root/scripts/ci/install-moon.sh" "$root/scripts/ci/install-mbx.sh" "$root/scripts/ci/install-public-api.sh" "$stage/bake/scripts/ci/"
if [[ -n $verification ]]; then
  cp "$verification/bootstrap-verification-tools.sh" "$verification/check-verification-tools.sh" "$stage/bake/scripts/"
fi
git -C "$root" archive --format=tar HEAD Cargo.toml Cargo.lock crates vendor third_party | tar -xf - -C "$stage/bake/src"

cat > "$stage/bake/provision.sh" << 'PROVISION'
#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=$HOME/.local/bin
mkdir -p "$bin"
export PATH="$bin:$HOME/.cargo/bin:$PATH"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

rustup toolchain install 1.100.0 --profile minimal --component rustfmt,clippy --target wasm32-unknown-unknown --no-self-update
rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
rustup default 1.100.0

fetch() {
  local archive=$work/$1 url=$2 digest=$3
  shift 3
  curl -fsSL --retry 3 -o "$archive" "$url"
  printf '%s  %s\n' "$digest" "$archive" | sha256sum -c --quiet -
  mkdir -p "$archive.d"
  case $archive in
    *.zip) unzip -q "$archive" -d "$archive.d" ;;
    *) tar -xzf "$archive" -C "$archive.d" ;;
  esac
  for member in "$@"; do install -m 755 "$archive.d/$member" "$bin/"; done
}
fetch nextest.tar.gz https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.150/cargo-nextest-0.9.150-x86_64-unknown-linux-musl.tar.gz \
  84f0f9ba75d0b6fa117bc418d49747ba78e20e4583057f6fa628f1b17c17234d cargo-nextest
fetch cargo-deny.tar.gz https://github.com/EmbarkStudios/cargo-deny/releases/download/0.19.0/cargo-deny-0.19.0-x86_64-unknown-linux-musl.tar.gz \
  0e8c2aa59128612c90d9e09c02204e912f29a5b8d9a64671b94608cbe09e064f cargo-deny-0.19.0-x86_64-unknown-linux-musl/cargo-deny
fetch wasm-bindgen.tar.gz https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.129/wasm-bindgen-0.2.129-x86_64-unknown-linux-musl.tar.gz \
  82d12bb940e2d4e72e0d5605387fc1b8ca179044e012b620f0ce4e7440e8320e wasm-bindgen-0.2.129-x86_64-unknown-linux-musl/wasm-bindgen
fetch uv.tar.gz https://github.com/astral-sh/uv/releases/download/0.13.7/uv-x86_64-unknown-linux-musl.tar.gz \
  287491da03f2a785c70fa75b13e1f849918c2f2b5415fe84876b8214eeb792f9 uv-x86_64-unknown-linux-musl/uv uv-x86_64-unknown-linux-musl/uvx
fetch mold.tar.gz https://github.com/rui314/mold/releases/download/v3.0.0/mold-3.0.0-x86_64-linux.tar.gz \
  6c90d4a474c7c0409dfb575be03a5345878ac14fdba18de8b40fa58c60121189 mold-3.0.0-x86_64-linux/bin/mold
ln -sf mold "$bin/ld.mold"
fetch bun.zip https://github.com/oven-sh/bun/releases/download/bun-v1.4.5/bun-linux-x64.zip \
  94559b3b528995a49452f9f2404cec74f2efd7d06e0a000a8cd214b02c3666eb bun-linux-x64/bun
bash "$here/scripts/ci/install-moon.sh" "$bin"
bash "$here/scripts/ci/install-mbx.sh" "$bin"
bash "$here/scripts/ci/install-public-api.sh" "$bin"

if [[ -f $here/scripts/bootstrap-verification-tools.sh ]]; then
  export NORN_VERIFICATION_TOOL_ROOT=$HOME/norn-verification-tools
  bash "$here/scripts/bootstrap-verification-tools.sh"
  bash "$here/scripts/check-verification-tools.sh"
fi

(cd "$here/src" && cargo fetch --locked)
(cd "$here/src" && cargo fetch --locked --manifest-path crates/norn-skeleton-guard/Cargo.toml)
(cd "$here/src/crates/norn-cell-rivet" && cargo fetch --locked)
rm -rf -- "$here/src"

cargo nextest --version | head -n 1
cargo-deny --version
wasm-bindgen --version
uv --version
mold --version
bun --version
moon --version
mbx --version
cargo-public-api --version
rustc +1.100.0 --version
rustc +nightly-2026-08-18 --version
PROVISION

started=$("$cli" new --from "$from" --type "$type" --ttl 7200 --no-env --fail-fast --json)
vm=$(jq -r 'select(.event == "ready") | .id' <<< "$started" | tail -n 1)
[[ -n $vm && $vm != null ]] || { echo "bake: no VM became ready" >&2; exit 1; }
"$cli" push "$vm" "$stage/bake" --to /home/user/bake
"$cli" exec "$vm" --timeout 0 -- bash /home/user/bake/provision.sh
"$cli" exec "$vm" --timeout 60 -- rm -rf /home/user/bake
"$cli" snapshot "$vm" "$name"
echo "bake: saved $name from $vm"
