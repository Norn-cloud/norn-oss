import hashlib
import json
import pathlib
import re
import subprocess
import sys

from snapshot import LEAN, capture


def lean_code(text):
    code = []
    pos = 0
    depth = 0
    while pos < len(text):
        if text.startswith("/-", pos):
            if depth == 0:
                code.append(" ")
            depth += 1
            pos += 2
        elif depth and text.startswith("-/", pos):
            depth -= 1
            pos += 2
        elif depth:
            if text[pos] == "\n":
                code.append("\n")
            pos += 1
        elif text.startswith("--", pos):
            end = text.find("\n", pos)
            pos = len(text) if end < 0 else end
        elif text[pos] == '"':
            pos += 1
            while pos < len(text) and text[pos] != '"':
                pos += 2 if text[pos] == "\\" else 1
            pos += 1
            code.append('""')
        else:
            code.append(text[pos])
            pos += 1
    if depth:
        raise ValueError("unclosed comment")
    return "".join(code)


expected_version, original_root, build_path, audit_path = sys.argv[1:]
files = [pathlib.Path(name + ".lean") for name in (*LEAN, "Inputs", "VersionScanSource")]
source = "\n".join(lean_code(f.read_text()) for f in files)
policy_path = pathlib.Path("../../crates/norn-checker/src/proof_policy.json")
policy = json.loads(policy_path.read_bytes())
targets = {
    "admission-soundness": ("admission_soundness", "AdmissionSoundness"),
    "execution-refinement": ("execution_refinement", "ExecutionRefinement"),
    "information-flow": ("observer_noninterference", "ObserverNoninterference"),
    "feature-completeness": ("feature_completeness", "FeatureCompleteness"),
    "progress": ("accepted_progress", "AcceptedProgress"),
}
challenges = {
    "admission-soundness": ("admissionFault", "malformed_admission_breaks_soundness"),
    "execution-refinement": ("executionFault", "lost_write_breaks_execution_refinement"),
    "information-flow": ("privacyFault", "balance_disclosure_breaks_noninterference"),
    "feature-completeness": ("featureFault", "missing_client_breaks_feature_completeness"),
    "progress": ("progressFault", "lost_delivery_breaks_fair_progress"),
}
if policy["minimum"] != "unbounded-composition" or {k: v["theorem"] for k, v in policy["laws"].items()} != {k: v[0] for k, v in targets.items()}:
    raise SystemExit("proof policy and required goals disagree")

build = pathlib.Path(build_path).read_text()
audit = pathlib.Path(audit_path).read_text()
expected = lean_code(pathlib.Path("Audit.lean").read_text())
if expected.splitlines().count("example : Cash.model.Guarantees := Cash.treasury_five_promises") != 1:
    raise SystemExit("missing concrete treasury goals")
for theorem, goal in [*targets.values(), ("compose_engine", "Guarantees")]:
    rules = "Rules" if goal == "Guarantees" else goal + "Rules"
    line = f"example (m : Engine) : {rules} m → m.{goal} := {theorem}"
    if expected.splitlines().count(line) != 1:
        raise SystemExit("missing independent type check for " + theorem)
for law, (variant, negative) in challenges.items():
    expected_goal = f"example : ¬ {variant}.{targets[law][1]} := {negative}"
    if expected.splitlines().count(expected_goal) != 1:
        raise SystemExit("missing negative goal for " + law)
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
parser_ok = parser_fixture_check() and lean_code(
    'theorem x /- sorry /- admit -/ -/ := "--" -- sorry\n  sorry') == 'theorem x   := "" \n  sorry'
snapshot = json.loads(pathlib.Path("snapshot.json").read_bytes())
if capture(pathlib.Path("../..")) != snapshot or capture(pathlib.Path(original_root)) != snapshot:
    raise SystemExit("proof inputs changed during replay")
passed = not missing and not unexpected and not custom_axioms and not warnings and not errors and parser_ok and not proof_holes
result = {
    "status": "passed" if passed else "failed",
    "lean": expected_version,
    "modules": json.loads(pathlib.Path("modules.json").read_bytes()),
    "checked_declarations": sorted(seen),
    "dependencies": {name: sorted(values) for name, values in parsed.items()},
    "scope": "unbounded conditional engine, journal, version scan, lifecycle, storage-to-subscription, accepted reservation and test-authorized cash count models",
    "treasury_ir_controls": json.loads(pathlib.Path("treasury-controls.json").read_bytes()),
    "cash_model_controls": json.loads(pathlib.Path("cash-controls.json").read_bytes()),
    "input_sha256": snapshot,
    "version_scan": json.loads(pathlib.Path("scan.json").read_bytes()),
    "policy_sha256": hashlib.sha256(policy_path.read_bytes()).hexdigest(),
    "source_sha256": {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in files},
    "implementation_correspondence": "unknown",
    "required_laws": {k: {"theorem": v[0], "goal": v[1], "rejected_substitution": True,
                           "counterexample": challenges[k][1]} for k, v in targets.items()},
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
