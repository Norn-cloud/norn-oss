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
  # Separate GitHub-hosted and standalone runner environments without splitting
  # the cache namespace mid-run when the hosted runner rolls patch versions.
  printf '%s\n' "${ImageOS:-}" "${RUNNER_ENVIRONMENT:-}"
} | sha256sum | cut -d' ' -f1
