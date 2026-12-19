import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
POLICY = ROOT / "crates/norn-checker/src/proof_policy.json"
FLAGS = ["--crate-type=lib", "--edition=2024", "--no-cheating", "--num-threads", "1",
         "-Zcrate-attr=verus::untrusted"]
CHECKER = "crates/norn-cert/src/cert_core.rs"
CLAIMS = "crates/norn-kernel/src/action_commit/v2_claims_core.rs"
SEARCH = "crates/norn-cell/src/search/visibility_core.rs"
VISIBILITY = "crates/norn-api/src/privacy/row_visibility.rs"
STORE = "crates/norn-cell/src/marking_evidence.rs"
FUEL = "crates/norn-core/src/fuel_core.rs"

CONTROLS = [
    ("accept-wrong-certificate", "admission-soundness", CHECKER, "admit",
     "Evidence::Checked => binding_matches(claimed, expected)", "Evidence::Checked => true"),
    ("consume-twice", "execution-refinement", CLAIMS, "decide",
     "KeyState::Consumed) => {\n            Err(KeyRefusal::AlreadyConsumed)",
     "KeyState::Consumed) => {\n            Ok(version)"),
    ("ignore-missing-markings", "information-flow", VISIBILITY, "decide",
     "if !evidence {", "if false {"),
    ("return-revoked-value", "information-flow", VISIBILITY, "decide",
     "(Grant::Population, false) => Presentation::Withhold",
     "(Grant::Population, false) => Presentation::Project"),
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
    matches = list(re.finditer(rf"\bfn {re.escape(function)}\(", source))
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


def run(work):
    policy = json.loads(POLICY.read_bytes())
    if {law for _, law, *_ in CONTROLS} != set(policy["laws"]):
        raise ValueError("each required law needs a negative control")
    modules = json.loads((ROOT / "crates/norn-skeleton-guard/verus-manifest.json").read_bytes())["modules"]
    audited = {}
    controls = {}
    for name, law, unit, function, before, after in CONTROLS:
        if unit not in modules or name in controls:
            raise ValueError(f"{name}: unregistered module or duplicate control")
        original = ROOT / unit
        data = original.read_bytes()
        if unit not in audited:
            status, summaries, output = verify(original, work)
            if status or len(summaries) != 1 or int(summaries[0][0]) == 0 or int(summaries[0][1]):
                raise ValueError(f"{unit}: clean program did not prove\n{output}")
            audited[unit] = sha(data)
        changed, lines = mutate(data.decode(), function, before, after)
        file = work / original.name
        file.write_text(changed)
        status, summaries, output = verify(file, work)
        locations = re.findall(rf"{re.escape(file.name)}:(\d+):\d+", output)
        if (status != 1 or len(summaries) != 1 or int(summaries[0][1]) == 0
                or "postcondition not satisfied" not in output
                or not any(int(line) in lines for line in locations)):
            raise ValueError(f"{name}: expected the named contract to reject this change\n{output}")
        controls[name] = {"law": law, "module": unit, "function": function,
                          "mutant_sha256": sha(file.read_bytes()), "failure": "postcondition"}
        print(f"rejected {name} in {unit}::{function}", file=sys.stderr)
    return {"scope": "sampled implementation mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "modules": audited, "controls": controls}


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        print(json.dumps(run(Path(tmp)), sort_keys=True))
