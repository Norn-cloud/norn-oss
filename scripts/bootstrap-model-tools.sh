#!/usr/bin/env bash
# Zero-Java model checking and proof toolchain. Every artifact is checksum- or commit-pinned:
#   * Quint 0.35.0 (release binary, SHA-256): the one spec language; `quint verify --backend veil`
#     model-checks and proves with Veil 2.0.
#   * elan 4.2.3 and Lean v4.35.0 (release archives, SHA-256): the toolchain of the Lean workspace
#     that Quint 0.35.0 ships, which pins Veil and each of its dependencies by commit in its
#     lake-manifest.json; Quint uses this elan because it is on PATH, and elan never resolves a
#     toolchain by itself here.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tool_root="$(realpath -m "${NORN_VERIFICATION_TOOL_ROOT:-$repo_root/target/verification-tools}")"
download_root="$tool_root/downloads"
bin_root="$tool_root/bin"
mkdir -p "$download_root" "$bin_root"

QUINT_VERSION="0.35.0"
QUINT_SHA256="97168714b661bda7383383f1104e1482d2fc5bda245ac8f49d292c17464c0b39"
ELAN_VERSION="4.2.3"
ELAN_SHA256="df0b2b3a439961ffcbb3985214365ffe40f49bc871df04dff268c7d8e21ca8b2"
LEAN_VERSION="4.35.0"
LEAN_SHA256="c8531faaa4a93d5a4dae0c742cbc1bd42a2993594d02f93a9d629ebf299fb2c8"

download_verified() {
  local url="$1" sha256="$2" destination="$3"
  if [[ -f "$destination" ]] && printf '%s  %s\n' "$sha256" "$destination" | sha256sum --check --status; then
    return
  fi
  rm -f "$destination"
  curl --fail --location --retry 3 --silent --show-error --output "$destination" "$url"
  printf '%s  %s\n' "$sha256" "$destination" | sha256sum --check --status || {
    echo "checksum mismatch: $url" >&2
    rm -f "$destination"
    exit 1
  }
}

install_quint() {
  local binary="$tool_root/quint-$QUINT_VERSION/quint"
  mkdir -p "$(dirname "$binary")"
  download_verified "https://github.com/informalsystems/quint/releases/download/v$QUINT_VERSION/quint-linux-amd64" \
    "$QUINT_SHA256" "$binary"
  chmod +x "$binary"
  ln -sfn "$binary" "$bin_root/quint"
  "$bin_root/quint" --version | grep -Fx "$QUINT_VERSION"
}

install_lean() {
  local elan_archive="$download_root/elan-$ELAN_VERSION-x86_64-unknown-linux-gnu.tar.gz"
  download_verified "https://github.com/leanprover/elan/releases/download/v$ELAN_VERSION/elan-x86_64-unknown-linux-gnu.tar.gz" \
    "$ELAN_SHA256" "$elan_archive"
  local unpack="$tool_root/elan-installer-$ELAN_VERSION"
  if [[ ! -x "$unpack/elan-init" ]]; then
    mkdir -p "$unpack"
    tar -xzf "$elan_archive" -C "$unpack"
  fi
  export ELAN_HOME="$tool_root/elan"
  if [[ ! -x "$ELAN_HOME/bin/elan" ]]; then
    "$unpack/elan-init" -y --no-modify-path --default-toolchain none
  fi
  local name="lean-$LEAN_VERSION-linux"
  local archive="$download_root/$name.zip"
  # elan's own directory for `leanprover/lean4:v4.35.0`: filled from the pinned archive, so
  # elan finds the toolchain installed and never downloads one.
  local root="$ELAN_HOME/toolchains/leanprover--lean4---v$LEAN_VERSION"
  if [[ ! -x "$root/bin/lean" ]]; then
    download_verified "https://github.com/leanprover/lean4/releases/download/v$LEAN_VERSION/$name.zip" \
      "$LEAN_SHA256" "$archive"
    rm -rf "$root.partial"
    mkdir -p "$root.partial"
    unzip -q "$archive" -d "$root.partial"
    mv "$root.partial/$name" "$root"
    rmdir "$root.partial"
    # The archive is a gigabyte; the checked toolchain is what stays.
    rm -f "$archive"
  fi
  "$ELAN_HOME/bin/elan" toolchain list | grep -F "leanprover/lean4:v$LEAN_VERSION"
  "$root/bin/lean" --version | grep -F "version $LEAN_VERSION,"
  for proxy in elan lake lean; do
    ln -sfn "$ELAN_HOME/bin/$proxy" "$bin_root/$proxy"
  done
}

# Veil, as Quint's Lean workspace fetches it, with one patch (verification/toolchain/
# veil-max-rec-depth.patch, TRUST-VEIL-MAX-REC-DEPTH): Veil sets Lean's maxRecDepth to 1024
# whenever it opens a spec, and no option of a spec can raise it, so wide specs stop elaborating.
# The patch raises that elaboration limit to 8192; Lean's kernel still checks every result. Both
# the upstream file and the patched one are pinned by hash, at the pinned Veil commit.
VEIL_COMMIT="57447722e7f25f06c75cff8735d10d41697afc14"
VEIL_BASE_SHA256="6469e927d93b8c8b2031e03a6e9e7d730f9038a73ac63171b46c46a5c3381b1f"
VEIL_BASE_PATCHED_SHA256="f77ea2ebd07718c82f0a0d72d490a2a9248c6b835a544bb6b70f24cd093c56b9"
VEIL_PATCH="$repo_root/verification/toolchain/veil-max-rec-depth.patch"

install_veil() {
  export ELAN_HOME="$tool_root/elan"
  export QUINT_HOME="${QUINT_HOME:-$tool_root/quint-home}"
  export PATH="$bin_root:$PATH"
  local workspaces=("$QUINT_HOME"/veil/workspace-*)
  if [[ ! -d "${workspaces[0]}/.lake/packages/veil" ]]; then
    # Quint sets its workspace up (Lean, Veil and their dependencies) at its first Veil check.
    local probe
    probe="$(mktemp -d "${TMPDIR:-/tmp}/norn-veil-setup.XXXXXX")"
    printf 'module setup {\n  var x: int\n  action init = x'"'"' = 0\n  action step = x'"'"' = x\n  def ok = x == 0\n}\n' > "$probe/setup.qnt"
    quint verify --backend veil "$probe/setup.qnt" --invariants ok > "$probe/setup.log" 2>&1 \
      || { tail -n 40 "$probe/setup.log" >&2; rm -rf "$probe"; exit 1; }
    rm -rf "$probe"
    workspaces=("$QUINT_HOME"/veil/workspace-*)
  fi
  [[ ${#workspaces[@]} -eq 1 && -d "${workspaces[0]}/.lake/packages/veil" ]] || {
    echo "expected exactly one Quint Veil workspace under $QUINT_HOME/veil" >&2
    exit 1
  }
  local workspace="${workspaces[0]}" veil="${workspaces[0]}/.lake/packages/veil"
  [[ "$(git -C "$veil" rev-parse HEAD)" == "$VEIL_COMMIT" ]] || { echo "Veil is not at $VEIL_COMMIT" >&2; exit 1; }
  local base="$veil/Veil/Base.lean" digest
  digest="$(sha256sum "$base" | cut -d' ' -f1)"
  if [[ "$digest" == "$VEIL_BASE_SHA256" ]]; then
    patch --quiet --forward -p1 -d "$veil" < "$VEIL_PATCH"
    digest="$(sha256sum "$base" | cut -d' ' -f1)"
  fi
  [[ "$digest" == "$VEIL_BASE_PATCHED_SHA256" ]] || { echo "unexpected Veil/Base.lean $digest" >&2; exit 1; }
  # Rebuild what depends on the patched file (a no-op once built).
  (cd "$workspace" && lake build Quint > /dev/null) || { echo "rebuilding Veil failed" >&2; exit 1; }
  echo "Veil $VEIL_COMMIT with verification/toolchain/veil-max-rec-depth.patch"
}

case "${1:-}" in
  --quint) install_quint ;;
  --lean) install_lean ;;
  --veil) install_veil ;;
  --all) install_quint; install_lean; install_veil ;;
  *) echo "usage: $0 --quint|--lean|--veil|--all" >&2; exit 2 ;;
esac
