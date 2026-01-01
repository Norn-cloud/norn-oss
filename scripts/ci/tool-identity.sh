#!/usr/bin/env bash
set -euo pipefail
# Hash the runtime and ABI together. Never put host paths or secret values in
# GitHub cache keys. Individual task inputs hash relevant compiler flags. The
# identity binds this script too: a change to what it fingerprints starts a new
# Moon cache namespace.
{
  cat "${BASH_SOURCE[0]}"
  uname -sm
  cat /etc/os-release
  ldd --version
  cc --version
  mold --version
  rustc -vV
  rustup target list --installed
  cargo nextest --version
  bun --version
  node --version
  python3 --version
  wasm-bindgen --version
  # The runner image pins system dependencies (including Chrome). Its
  # absence on a standalone VM creates a separate cache namespace.
  printf '%s\n' "${ImageOS:-}" "${ImageVersion:-}" "${RUNNER_ENVIRONMENT:-}"
} | sha256sum | cut -d' ' -f1
