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
for module in Semantics Interfaces Domains Assurance Specification Rules Composition; do
  if ! lean -o "$tmp_dir/$module.olean" "$assurance_dir/$module.lean" >>"$build_output" 2>&1; then
    cat "$build_output" >&2
    python3 -c 'import json; print(json.dumps({"status":"failed","reason":"assurance-build"}))'
    exit 1
  fi
done
if ! lean "$assurance_dir/Audit.lean" >"$audit_output" 2>&1; then
  cat "$audit_output" >&2
  python3 -c 'import json; print(json.dumps({"status":"failed","reason":"axiom-audit-build"}))'
  exit 1
fi

python3 - "$expected_version" "$assurance_dir/Assurance.lean" "$build_output" "$audit_output" <<'PY'
import hashlib
import json
import pathlib
import re
import subprocess
import sys

expected_version, source_path, build_path, audit_path = sys.argv[1:]
files = [pathlib.Path(name + ".lean") for name in ("Semantics", "Interfaces", "Domains", "Assurance", "Specification", "Rules", "Composition")]
source = "\n".join(f.read_text() for f in files)
policy_path = pathlib.Path("../../crates/norn-checker/src/proof_policy.json")
policy = json.loads(policy_path.read_bytes())
targets = {
    "admission-soundness": ("admission_soundness", "AdmissionSoundness"),
    "execution-refinement": ("execution_refinement", "ExecutionRefinement"),
    "information-flow": ("observer_noninterference", "ObserverNoninterference"),
    "feature-completeness": ("feature_completeness", "FeatureCompleteness"),
    "progress": ("accepted_progress", "AcceptedProgress"),
}
if policy["minimum"] != "unbounded-composition" or {k: v["theorem"] for k, v in policy["laws"].items()} != {k: v[0] for k, v in targets.items()}:
    raise SystemExit("proof policy and required goals disagree")

build = pathlib.Path(build_path).read_text()
audit = pathlib.Path(audit_path).read_text()
expected = pathlib.Path("Audit.lean").read_text()
for theorem, goal in [*targets.values(), ("compose_engine", "Guarantees")]:
    rules = "Rules" if goal == "Guarantees" else goal + "Rules"
    line = f"example (m : Engine) : {rules} m → m.{goal} := {theorem}"
    if expected.splitlines().count(line) != 1:
        raise SystemExit("missing independent type check for " + theorem)
source += "\n" + expected
swapped = pathlib.Path(build_path).with_name("Swapped.lean")
substitutions = ["import Composition", "open Norn.Assurance"]
goals = list(targets.values())
for i, (_, goal) in enumerate(goals):
    other = goals[(i + 1) % len(goals)][0]
    substitutions.append(f"example (m : Engine) : {goal}Rules m → m.{goal} := {other}")
swapped.write_text("\n".join(substitutions) + "\n")
negative = subprocess.run(["lean", str(swapped)], capture_output=True, text=True, timeout=60)
failure = negative.stdout + negative.stderr
if (negative.returncode == 0 or len(re.findall(r"(?i)error: (?:application )?type mismatch", failure)) != len(goals)
        or any(goal not in failure for _, goal in goals)):
    print(failure, file=sys.stderr)
    raise SystemExit("unrelated theorems must fail each goal's type check")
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
    "scope": "unbounded conditional model, controls and treasury declared graph",
    "policy_sha256": hashlib.sha256(policy_path.read_bytes()).hexdigest(),
    "source_sha256": {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in [*files, pathlib.Path("Audit.lean")]},
    "implementation_correspondence": "unknown",
    "required_laws": {k: {"theorem": v[0], "goal": v[1], "rejected_substitution": True} for k, v in targets.items()},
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
