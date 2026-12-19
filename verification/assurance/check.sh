#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
python3 -B "$repo_root/verification/assurance/snapshot.py" "$repo_root" "$tmp_dir"
cd "$tmp_dir/verification/assurance"
expected_toolchain="$(cat ../kernel-l1/lean-toolchain)"
export ELAN_TOOLCHAIN="$expected_toolchain" LEAN_PATH="$PWD"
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

python3 -B inputs.py .
python3 -B version_scan.py > scan.json
failed=0
for module in Inputs Semantics Interfaces Domains Assurance Specification Rules Composition Probes VersionScanSource VersionScan StorageLink Reachability Shortest CashShift CashFlow CashWork CashProof Booking Subscription; do
  lean -o "$module.olean" "$module.lean" >>build.log 2>&1 || failed=1
done
if [[ "$failed" == 1 ]]; then
  cat build.log >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"assurance-build"}))'
  exit 1
fi
if ! lean Audit.lean >audit.log 2>&1; then
  cat audit.log >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"axiom-audit-build"}))'
  exit 1
fi
python3 -B cash_controls.py > cash-controls.json
python3 -B audit.py "$expected_version" "$repo_root" build.log audit.log
