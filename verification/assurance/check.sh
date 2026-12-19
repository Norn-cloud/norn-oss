#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
assurance_dir="$repo_root/verification/assurance"
toolchain_file="$repo_root/verification/kernel-l1/lean-toolchain"
expected_toolchain="$(cat "$toolchain_file")"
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

tmp_dir="$(mktemp -d)"
build_output="$tmp_dir/build.log"
audit_output="$tmp_dir/audit.log"
trap 'rm -rf "$tmp_dir"' EXIT
cd "$assurance_dir"
export LEAN_PATH="$tmp_dir"
python3 inputs.py "$tmp_dir"
(cd "$tmp_dir" && lean -o Inputs.olean Inputs.lean) >&2
if ! lean -o "$tmp_dir/Assurance.olean" "$assurance_dir/Assurance.lean" >"$build_output" 2>&1; then
  cat "$build_output" >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"assurance-build"}))'
  exit 1
fi
if ! lean "$assurance_dir/Audit.lean" >"$audit_output" 2>&1; then
  cat "$audit_output" >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"axiom-audit-build"}))'
  exit 1
fi

python3 - "$expected_version" "$assurance_dir/Assurance.lean" "$build_output" "$audit_output" <<'PY'
import json
import pathlib
import re
import sys

expected_version, source_path, build_path, audit_path = sys.argv[1:]
source = pathlib.Path(source_path).read_text()
build = pathlib.Path(build_path).read_text()
audit = pathlib.Path(audit_path).read_text()
expected = pathlib.Path("Audit.lean").read_text()
required = set(re.findall(r"(?m)^#print axioms (Norn[.\w]+)$", expected))
declared = set(re.findall(r"(?m)^theorem (\w+)", source))
audited = {name.rsplit(".", 1)[-1] for name in required}
if not declared or declared != audited or len(declared) != len(required):
    raise SystemExit(f"declarations and audit disagree: {sorted(declared ^ audited)}")

header = re.compile(
    r"(?m)^\s*(?:'([^']+)'|([^\n]+?))\s+(?:depends on axioms: \[([^\]]*)\]|does not depend on any axioms)\s*$"
)

def parse_axiom_report(output):
    parsed = {}
    for match in header.finditer(output):
        name = (match.group(1) or match.group(2)).strip()
        raw_axioms = match.group(3)
        parsed[name] = set() if raw_axioms is None else {
            item.strip() for item in raw_axioms.split(",") if item.strip()
        }
    return parsed

def parser_fixture_check():
    fixtures = (
        ("'Norn.Assurance.clean' does not depend on any axioms", "Norn.Assurance.clean", set()),
        ("'Norn.Assurance.standard' depends on axioms: [propext, Classical.choice]", "Norn.Assurance.standard", {"propext", "Classical.choice"}),
        ("Norn.Assurance.unquoted depends on axioms: [sorryAx]", "Norn.Assurance.unquoted", {"sorryAx"}),
    )
    for line, expected_name, expected_axioms in fixtures:
        result = parse_axiom_report(line)
        if result != {expected_name: expected_axioms}:
            return False
    return True

parsed = parse_axiom_report(audit)
seen = set(parsed)
allowed_axioms = {"Classical.choice", "propext", "Quot.sound"}
unexpected = {
    name: sorted(axioms - allowed_axioms)
    for name, axioms in parsed.items()
    if axioms - allowed_axioms
}
warnings = re.findall(r"(?im)^.*\bwarning:.*$", build + "\n" + audit)
errors = re.findall(r"(?im)^.*\berror:.*$", build + "\n" + audit)
missing = sorted(required - seen)
proof_holes = any("sorryAx" in axioms for axioms in parsed.values())
proof_holes = proof_holes or bool(re.search(r"\b(?:sorry|admit)\b", source))
custom_axioms = re.findall(r"(?im)^\s*(?:(?:private|protected|unsafe|noncomputable)\s+)*axiom\s+([^\s:]+)", source)
parser_ok = parser_fixture_check()
passed = not missing and not unexpected and not custom_axioms and not warnings and not errors and parser_ok and not proof_holes
result = {
    "status": "passed" if passed else "failed",
    "lean": expected_version,
    "checked_declarations": sorted(seen),
    "dependencies": {name: sorted(values) for name, values in parsed.items()},
    "scope": "abstract machine, controls and treasury declared graph",
    "artifact_set_file_sha256": pathlib.Path(build_path).with_name("input.sha256").read_text(),
    "missing_declarations": missing,
    "unexpected_axioms": unexpected,
    "custom_axiom_declarations": custom_axioms,
    "warnings": warnings,
    "errors": errors,
    "proof_holes": proof_holes,
    "axiom_parser_fixtures": "passed" if parser_ok else "failed",
}
print(json.dumps(result, sort_keys=True))
if not passed:
    print(build, file=sys.stderr)
    print(audit, file=sys.stderr)
    raise SystemExit(1)
PY
