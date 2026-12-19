import hashlib
import json
from pathlib import Path
import re


KERNEL = Path("crates/norn-kernel/src/action_commit")
SOURCE = KERNEL / "v2_commit.rs"
WITNESS = KERNEL / "v2_witness.rs"
CHECK = "checks.check_versions(ClaimsVerified(PhantomData))?;"
LOAD = "let now = self.plan.host.load(key).map_err(V2Stop::Host)?.version;"
LOOP = "for (key, read) in self.plan.rows.values()"
STALE_CHECK = "if now != *read { return Err(V2Stop::StaleRead { key: key.clone(), read: *read, now, }); }"
CONTROLS = {
    "extra-read": (
        LOAD,
        "self.plan.host.load(key).map_err(V2Stop::Host)?; " + LOAD,
        "version scan must issue one host.load per row",
    ),
    "pass-stale": (
        "if now != *read",
        "if now == *read",
        "version scan must reject mismatched versions with StaleRead",
    ),
    "wrong-key": (
        ".load(key)",
        ".load(&self.plan.record.object)",
        "version scan must load each row's key",
    ),
    "skip-row": (
        LOOP,
        LOOP + ".skip(1)",
        "version scan must iterate all rows in BTreeMap order",
    ),
    "reverse-order": (
        LOOP,
        LOOP + ".rev()",
        "version scan must iterate all rows in BTreeMap order",
    ),
}


def translate(source, witness):
    if source.count("fn check_versions(") != 1 or source.count("pub rows: &'a BTreeMap<ReadPath, (FactKey, FactVersion)>") != 1:
        raise ValueError("the version row type or entry changed")
    if source.count("with_snapshot(|snap| certify(snap, &mut checks))") != 1 or witness.count(CHECK) != 1:
        raise ValueError("the commit no longer checks the version stage")
    stages = " ".join(witness.split())
    if ("checks.verify_claims(ReplayChecked(PhantomData), IfcCleared(PhantomData))?; " + CHECK
            + " let parts = checks.finalize(VersionsChecked(PhantomData))?;") not in stages:
        raise ValueError("the version check must run between claims and finalization")
    owner = "impl<'id, H: CellHost + ?Sized> CommitChecks<'id> for Checks<'_, '_, H> {"
    method = source.index("fn check_versions(")
    if source.count(owner) != 1 or source.index(owner) >= method or not source[:method].rstrip().endswith("}"):
        raise ValueError("unexpected owner of check_versions")
    finalize = source.find("fn finalize(", method)
    if finalize < 0:
        raise ValueError("missing finalize after check_versions")
    code = " ".join(source[method:finalize].split())
    shape = re.fullmatch(
        r"fn check_versions\(&mut self, _claims: ClaimsVerified<'id>\) -> Result<\(\), Self::Refusal> \{ "
        r"for \(key, read\) in ([^{}]+) \{ (.*) \} Ok\(\(\)\) \}",
        code,
    )
    if not shape:
        raise ValueError("unsupported version scan, review its semantics and costs")
    iterator, body = shape.group(1).strip(), shape.group(2)
    if iterator != "self.plan.rows.values()":
        raise ValueError("version scan must iterate all rows in BTreeMap order")
    if body.count(".load(") != 1:
        raise ValueError("version scan must issue one host.load per row")
    load_match = re.fullmatch(
        r"let now = self\.plan\.host\.load\(([^)]+)\)\.map_err\(V2Stop::Host\)\?\.version; (.*)",
        body,
    )
    if not load_match:
        raise ValueError("unsupported version scan, review its semantics and costs")
    if load_match.group(1) != "key":
        raise ValueError("version scan must load each row's key")
    if load_match.group(2) != STALE_CHECK:
        raise ValueError("version scan must reject mismatched versions with StaleRead")
    return """import Probes

namespace Norn.Assurance.Probes

def productionScan : Nat → Nat → Strategy
  | 0, _ => .finish none
  | count + 1, start => .load start fun response =>
      if response = .equal then productionScan count (start + 1)
      else .finish (some (start, response))

end Norn.Assurance.Probes
"""


def analyze(root):
    source, witness = [(root / path).read_text() for path in (SOURCE, WITNESS)]
    compiled = translate(source, witness)
    rejected = {}
    controls = {**CONTROLS, "skip-stage": (CHECK, "", "the commit no longer checks the version stage")}
    for name, (old, new, reason) in controls.items():
        target = witness if name == "skip-stage" else source
        if old == new or target.count(old) != 1:
            raise ValueError(f"{name} needs exactly one mutation site")
        mutation = target.replace(old, new)
        try:
            if name == "skip-stage":
                translate(source, mutation)
            else:
                translate(mutation, witness)
        except ValueError as error:
            if str(error) != reason:
                raise ValueError(f"{name} failed for wrong reason: {error}") from None
            rejected[name] = hashlib.sha256(mutation.encode()).hexdigest()
        else:
            raise ValueError("version scan control survived: " + name)
    if len(set(rejected.values())) != len(rejected):
        raise ValueError("duplicate version scan controls")
    return compiled, {
        "source": {str(path): hashlib.sha256((root / path).read_bytes()).hexdigest()
                   for path in (SOURCE, WITNESS)},
        "translated_sha256": hashlib.sha256(compiled.encode()).hexdigest(),
        "rejected_sources": rejected,
        "correspondence": "structural",
        "model": "exact sequential algorithm, independently variable stable responses per row",
        "cost": "number of host.load calls through the first different version or host error",
        "distinct_fact_keys": "unestablished",
    }


if __name__ == "__main__":
    compiled, report = analyze(Path("../.."))
    Path("VersionScanSource.lean").write_text(compiled)
    print(json.dumps(report, sort_keys=True))
