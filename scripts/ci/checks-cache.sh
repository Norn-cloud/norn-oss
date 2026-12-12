#!/usr/bin/env bash
# mbx 2.0 groups prefetch predictions by lockfile and profile. Clippy, the
# CLI and native oracles share both, but consume different artifact graphs.
# Keep the CLI in the existing namespace. Scope only the child command.
with_checks_cache() {
  local lane=$1
  shift
  # A PR introducing this split can only read the original cache. Wait
  # for the base branch to carry the corresponding writer before switching.
  if [[ ${NORN_CI_SCOPE:-} == affected && ${MBX_REMOTE_NAMESPACE:-} == norn-oss-checks ]] &&
    ! git cat-file -e "${NORN_CI_BASE:?}:scripts/ci/checks-cache.sh" 2>/dev/null; then
    "$@"
  elif [[ ${MBX_REMOTE_NAMESPACE:-} == norn-oss-checks ]]; then
    MBX_REMOTE_NAMESPACE="norn-oss-checks/$lane" "$@"
  else
    "$@"
  fi
}
