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
targets_text=$(python3 scripts/ci/affected.py targets "$group")
mapfile -t targets <<< "$targets_text"
if [[ ${NORN_CI_SCOPE:-full} == affected ]]; then
  NORN_CI_CRATES=$(python3 scripts/ci/affected.py crates)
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
exec moon run "${targets[@]}" "$@"
