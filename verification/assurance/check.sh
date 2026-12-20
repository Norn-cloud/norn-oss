#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
libdir="$(cd "${1:?pass the prepared proof library directory}" && pwd -L)"
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
python3 -B "$repo_root/verification/assurance/snapshot.py" "$repo_root" "$tmp_dir"
cd "$tmp_dir/verification/assurance"
expected_toolchain="$(cat ../kernel-l1/lean-toolchain)"
unset LEAN_SYSROOT
export ELAN_TOOLCHAIN="$expected_toolchain"
libpath="$(python3 -B libraries.py path "$libdir")"
export LEAN_PATH="$PWD:$libpath"
expected_version="${expected_toolchain##*:v}"
actual_version_line="$(lean --version 2>&1)"
actual_version="$(python3 -c 'import re,sys; m=re.search(r"\bLean \(version ([^, )]+)", sys.argv[1]); print(m.group(1) if m else "")' "$actual_version_line")"
if [[ -z "$actual_version" || "$actual_version" != "$expected_version" ]]; then
  python3 - "$expected_version" "$actual_version_line" <<'PY'
import json
import sys
print(json.dumps({"status": "failed", "reason": "lean-version", "expected": sys.argv[1], "actual": sys.argv[2]}, sort_keys=True))
PY
  exit 1
fi

lean_root="$(lean --print-prefix)"
test -x "$lean_root/bin/leanchecker"
export LEAN_SYSROOT="$lean_root" PATH="$lean_root/bin:$PATH"

python3 -B inputs.py .
python3 -B version_scan.py > scan.json
if ! python3 -B modules.py "$expected_version"; then
  if [[ -f build.log ]]; then cat build.log >&2; fi
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"assurance-build"}))'
  exit 1
fi
if ! lean -o Audit.olean Audit.lean >audit.log 2>&1; then
  cat audit.log >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"axiom-audit-build"}))'
  exit 1
fi
python3 -B cash_controls.py > cash-controls.json
python3 -B audit.py "$expected_version" "$repo_root" build.log audit.log
test "$(python3 -B libraries.py path "$libdir")" = "$libpath"
