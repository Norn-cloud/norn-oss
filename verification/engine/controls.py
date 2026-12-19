from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import traceback


ROOT = Path(__file__).resolve().parents[2]
POLICY = ROOT / "crates/norn-checker/src/proof_policy.json"
FLAGS = ["--crate-type=lib", "--edition=2024", "--no-cheating", "--num-threads", "1",
         "-Zcrate-attr=verus::untrusted"]
CHECKER = "crates/norn-cert/src/cert_core.rs"
FRONTIER = "crates/norn-checker/src/decision/frontier_core.rs"
RANK = "crates/norn-checker/src/feature_reachability/rank_core.rs"
RESOLUTION = "crates/norn-kernel/src/quantity/resolution_core.rs"
CLAIMS = "crates/norn-kernel/src/action_commit/v2_claims_core.rs"
SEARCH = "crates/norn-cell/src/search/visibility_core.rs"
VISIBILITY = "crates/norn-api/src/privacy/row_visibility.rs"
STORE = "crates/norn-cell/src/marking_evidence.rs"
FUEL = "crates/norn-core/src/fuel_core.rs"
BRIDGE = "verification/engine/marking_to_grid.rs"
SEARCH_BRIDGE = "verification/engine/marking_to_search.rs"
SEARCH_FAULTS = {
    "search-withheld-row": ("_ => Access::Denied,", "Some(Disclosure::Withheld(_)) => Access::Full, _ => Access::Denied,"),
    "search-quarantined-row": ("row.occurrence, row.held,", "row.occurrence, false,"),
    "search-stale-index": ("visibility_core::projected_fields_valid(&row.field_evidence)", "true"),
    "search-hidden-predicate": ("include_document(access, row.predicate_visible,", "include_document(access, true,"),
    "search-restricted-document": ("if row.restricted { Access::Limited }", "if false { Access::Limited }"),
}
HANDOFF_FAULTS = {
    "reuse-another-revision": ("read_all(requested, stored, count, slots)", "read_all(requested, requested, count, slots)"),
    "drop-slot-evidence": ("let evidence = read_all(requested, stored, count, slots);", "let evidence = true;"),
    "project-after-revocation": ("grant(occurrence, values)", "grant(occurrence, true)"),
    "skip-disclosure": ("grant(occurrence, values)", "grant(true, values)"),
    "skip-source-population": ("grant(source_population, source_values)", "grant(true, source_values)"),
    "skip-source-values": ("grant(source_population, source_values)", "grant(source_population, true)"),
}

CONTROLS = [
    ("accept-wrong-certificate", "admission-soundness", CHECKER, "admit",
     "Evidence::Checked => binding_matches(claimed, expected)", "Evidence::Checked => true"),
    ("accept-unrooted-rank", "feature-completeness", RANK, "validate_target",
     "Some(rank) => rank > 0 && has_predecessor", "Some(rank) => rank > 0"),
    ("trust-initial-edge", "feature-completeness", RANK, "validate_target",
     "if source.initial { Some(0) } else { source.rank }", "if source.initial { return true; } else { source.rank }"),
    ("accept-invalid-rank-list", "feature-completeness", RANK, "validate_targets",
     "if !validate_target(targets, index) {\n            return false;",
     "if !validate_target(targets, index) {\n            return true;"),
    ("ignore-path-coverage", "execution-refinement", FRONTIER, "dominates",
     "&& candidate.covered_paths >= other.covered_paths", "&& true"),
    ("discard-efficient-plan", "feature-completeness", FRONTIER, "is_nondominated",
     "\n    true", "\n    false"),
    ("consume-twice", "execution-refinement", CLAIMS, "decide",
     "KeyState::Consumed) => {\n            Err(KeyRefusal::AlreadyConsumed)",
     "KeyState::Consumed) => {\n            Ok(version)"),
    ("reopen-terminal-reservation", "execution-refinement", RESOLUTION, "decide",
     "if !matches!(status, ReservationStatus::Open) {", "if false {"),
    ("post-at-expiry", "execution-refinement", RESOLUTION, "decide",
     "let expired = now >= deadline;", "let expired = now > deadline;"),
    ("close-partial-reservation", "feature-completeness", RESOLUTION, "finish",
     "if complete {", "if true {"),
    ("ignore-source-population", "information-flow", VISIBILITY, "compose",
     "if matches!(row, Grant::Hidden) || matches!(source, Grant::Hidden) {", "if matches!(row, Grant::Hidden) {"),
    ("ignore-source-values", "information-flow", VISIBILITY, "compose",
     "else if matches!(row, Grant::Values) && matches!(source, Grant::Values) {", "else if matches!(row, Grant::Values) {"),
    ("ignore-missing-markings", "information-flow", VISIBILITY, "decide",
     "if !evidence {", "if false {"),
    ("return-revoked-value", "information-flow", VISIBILITY, "decide",
     "(Grant::Population, false) => Presentation::Withhold",
     "(Grant::Population, false) => Presentation::Project"),
    ("return-payload-to-population", "information-flow", VISIBILITY, "disclose",
     "(Presentation::Withhold, _) => Some(Disclosure::Withheld(identity)),",
     "(Presentation::Withhold, Some(m)) => Some(Disclosure::Projected(identity, value, m)),"),
    ("erase-authorized-payload", "feature-completeness", VISIBILITY, "disclose",
     "Some(Disclosure::Projected(identity, value, m))", "Some(Disclosure::Withheld(identity))"),
    ("expose-held-identity", "information-flow", VISIBILITY, "disclose",
     "Some(Disclosure::Quarantined)", "Some(Disclosure::Withheld(identity))"),
    ("accept-new-sparse-row", "information-flow", STORE, "legacy_sparse_allowed",
     "&& commit_seq <= adopted_through", "&& commit_seq <= current_seq"),
    ("substitute-snapshot", "information-flow", STORE, "bind_snapshot",
     "expected > 0 && recorded == expected", "expected > 0"),
    ("accept-another-version", "information-flow", STORE, "accept_slot",
     "if version != self.version", "if false"),
    ("accept-excess-slots", "information-flow", STORE, "accept_slot",
     "None => None,", "None => Some(self),"),
    ("accept-missing-slots", "information-flow", STORE, "is_complete",
     "self.remaining == 0", "true"),
    ("accept-masked-index-field", "information-flow", SEARCH, "decide_field",
     "if restricted {", "if false {"),
    ("accept-stale-index-field", "information-flow", SEARCH, "decide_field",
     "else if matches_current {", "else if true {"),
    ("discard-visible-index-field", "feature-completeness", SEARCH, "decide_field",
     "else if matches_current {", "else if false {"),
    ("accept-stale-projection", "information-flow", SEARCH, "projected_fields_valid",
     "FieldDecision::RejectDocument => return false,", "FieldDecision::RejectDocument => return true,"),
    ("accept-empty-projection", "feature-completeness", SEARCH, "projected_fields_valid",
     "\n    has_visible_text", "\n    true"),
    ("ignore-hidden-filter", "information-flow", SEARCH, "include_document",
     "if !predicate_visible {", "if false {"),
    ("rank-hidden-field", "information-flow", SEARCH, "include_document",
     "Access::Limited => fieldwise", "Access::Limited => true"),
    ("deny-every-read", "feature-completeness", VISIBILITY, "decide",
     "(Grant::Values, false) => Presentation::Project", "(Grant::Values, false) => Presentation::Omit"),
    ("reuse-exhausted-fuel", "progress", FUEL, "charge",
     "if !self.exhausted && needed <= self.limit", "if needed <= self.limit"),
]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def mutate(source, function, before, after):
    matches = list(re.finditer(rf"\bfn {re.escape(function)}(?:<[^>\n]+>)?\(", source))
    if len(matches) != 1 or before == after:
        raise ValueError(f"{function}: expected one executable function and a nontrivial change")
    start = matches[0].start()
    indent = re.match(r"[ \t]*", source[source.rfind("\n", 0, start) + 1:start]).group()
    end = source.index("\n" + indent + "}", start)
    body = source[start:end]
    if body.count(before) != 1:
        raise ValueError(f"{function}: mutation site changed")
    result = source[:start] + body.replace(before, after) + source[end:]
    contract = source.rindex("#[cfg_attr(verus_keep_ghost, verus_spec(", 0, start)
    lines = range(source.count("\n", 0, contract) + 1, source.count("\n", 0, start) + 2)
    return result, lines


def verify(file, work):
    result = subprocess.run(["verus", *FLAGS, str(file)], cwd=work, text=True,
                            capture_output=True, timeout=120)
    output = result.stdout + "\n" + result.stderr
    summaries = re.findall(r"(?m)^verification results:: (\d+) verified, (\d+) errors?$", output)
    return result.returncode, summaries, output


def fails_postcondition(output, file, lines):
    errors = re.findall(r"(?ms)^error(?:\[[^\]\n]*\])?: (.*?)(?=^(?:note|warning|error)(?:\[[^\]\n]*\])?: |\Z)", output)
    errors = [error for error in errors if not error.startswith("aborting due to ")]
    if not errors:
        return False
    for error in errors:
        if not error.startswith("postcondition not satisfied\n"):
            return False
        location = re.search(rf"(?m)^\s*-->\s+(?:.*[/\\])?{re.escape(file.name)}:(\d+):\d+", error)
        if not location or int(location[1]) not in lines:
            return False
    return True


def require_rejection(work, name, file, lines):
    status, summaries, output = verify(file, work)
    if (status != 1 or len(summaries) != 1 or int(summaries[0][1]) == 0
            or not fails_postcondition(output, file, lines)):
        raise ValueError(f"{name}: expected the named contract to reject this change\n{output}")
    print(f"rejected {name} in {file.name}", file=sys.stderr)


BRIDGES = {
    "grid": (BRIDGE, "durable->authority", "exact_grid_observations", HANDOFF_FAULTS,
             (STORE, VISIBILITY, BRIDGE),
             "versioned snapshot and authority to the exact permitted identity or typed payload for arbitrary slot sequences"),
    "search": (SEARCH_BRIDGE, "authority->derived", "include_row", SEARCH_FAULTS,
               (STORE, VISIBILITY, BRIDGE, SEARCH, SEARCH_BRIDGE),
               "grid presentation, current field evidence and authorized search eligibility for arbitrary row sequences"),
}


def bridge_material(key):
    path, edge, theorem, faults, files, scope = BRIDGES[key]
    source = (ROOT / path).read_text()
    inputs = {file: sha((ROOT / file).read_bytes()) for file in files}
    mutants = {}
    declaration, = re.finditer(rf"\bfn {re.escape(theorem)}(?:<[^>\n]+>)?\(", source)
    start = source.index("\n    {", declaration.end())
    end = source.index("\n    }", start)
    contract, implementation, suffix = source[:start], source[start:end], source[end:]
    for name, (old, new) in faults.items():
        if implementation.count(old) != 1:
            raise ValueError(f"{name}: missing or ambiguous handoff control")
        mutants[name] = contract + implementation.replace(old, new) + suffix
    return {
        "link": edge, "theorem": theorem, "scope": scope, "inputs_sha256": inputs,
        "rejected_mutants": {k: sha(v.encode()) for k, v in mutants.items()},
        "implementation_correspondence": "structural",
    }, mutants


def check_bridge(work, key):
    material, mutants = bridge_material(key)
    for path, digest in material["inputs_sha256"].items():
        target = work / path
        target.parent.mkdir(parents=True, exist_ok=True)
        data = (ROOT / path).read_bytes()
        if sha(data) != digest:
            raise ValueError(f"changed handoff input {path}")
        target.write_bytes(data)
    file = work / BRIDGES[key][0]
    status, summaries, output = verify(file, work)
    if status or len(summaries) != 1 or not int(summaries[0][0]) or int(summaries[0][1]):
        raise ValueError(f"{key}: clean handoff did not prove\n{output}")
    for name, changed in mutants.items():
        file.write_text(changed)
        start = changed.index("fn " + material["theorem"])
        end = changed.index("\n    {", start)
        lines = range(changed.count("\n", 0, start) + 1, changed.count("\n", 0, end) + 2)
        require_rejection(work, name, file, lines)
    return material


def check_module(work, unit, cases):
    work.mkdir(parents=True)
    original = ROOT / unit
    data = original.read_bytes()
    status, summaries, output = verify(original, work)
    if status or len(summaries) != 1 or int(summaries[0][0]) == 0 or int(summaries[0][1]):
        raise ValueError(f"{unit}: clean program did not prove\n{output}")
    controls = {}
    file = work / original.name
    for name, law, function, before, after in cases:
        changed, lines = mutate(data.decode(), function, before, after)
        file.write_text(changed)
        require_rejection(work, name, file, lines)
        controls[name] = {"law": law, "module": unit, "function": function,
                          "mutant_sha256": sha(file.read_bytes()), "failure": "postcondition"}
    return sha(data), controls


class ControlFailures(RuntimeError):
    def __init__(self, failures):
        self.failures = failures
        details = "\n".join(
            f"{name}\n{detail.rstrip()}" for name, detail in failures
        )
        super().__init__(f"{len(failures)} independent engine proof control job(s) failed\n{details}")


def run(work):
    policy = json.loads(POLICY.read_bytes())
    if {law for _, law, *_ in CONTROLS} != set(policy["laws"]):
        raise ValueError("each required law needs a negative control")
    modules = json.loads((ROOT / "crates/norn-skeleton-guard/verus-manifest.json").read_bytes())["modules"]
    grouped, names = {}, set()
    for name, law, unit, function, before, after in CONTROLS:
        if unit not in modules or name in names:
            raise ValueError(f"{name}: unregistered module or duplicate control")
        names.add(name)
        grouped.setdefault(unit, []).append((name, law, function, before, after))
    audited, controls, handoffs = {}, {}, {}
    failures = []
    with ThreadPoolExecutor(max_workers=4) as pool:
        links = {key: pool.submit(check_bridge, work / key, key) for key in BRIDGES}
        jobs = {unit: pool.submit(check_module, work / str(i), unit, cases)
                for i, (unit, cases) in enumerate(grouped.items())}
        for unit, job in jobs.items():
            try:
                audited[unit], results = job.result()
                controls.update(results)
            except Exception:
                failures.append((f"Verus module {unit}", traceback.format_exc()))
        for key, job in links.items():
            try:
                handoffs[key] = job.result()
            except Exception:
                failures.append((f"Verus handoff {key}", traceback.format_exc()))
    if failures:
        raise ControlFailures(failures)
    return {"scope": "sampled implementation mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "modules": audited, "controls": controls, "handoffs": handoffs}


def main():
    try:
        with tempfile.TemporaryDirectory() as tmp:
            report = run(Path(tmp))
    except ControlFailures as error:
        print(str(error), file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
