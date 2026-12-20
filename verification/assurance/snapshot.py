import hashlib
import json
from pathlib import Path
import sys


DIR = Path("verification/assurance")
LEAN = ("Semantics", "Trace", "Interfaces", "Domains", "Assurance", "Specification", "Rules", "Composition",
        "Probes", "VersionScan", "StorageLink", "Adaptive", "Checkpoint", "CheckpointSwap",
        "Reachability", "Shortest", "RankBridge",
        "CashShift", "CashFlow", "CashWork", "CashProof", "Counterexamples", "Frontier", "Booking", "Subscription", "Delivery", "Audit")
SOURCES = (
    *(DIR / (name + ".lean") for name in LEAN),
    *(DIR / name for name in ("inputs.py", "treasury.py", "treasury-release.json", "cash_controls.py",
                               "version_scan.py", "modules.py", "snapshot.py", "check.sh", "audit.py",
                               "libraries.py", "upstream.py", "ProofUses.lean")),
    Path("verification/kernel-l1/lean-toolchain"),
    Path("crates/norn-checker/src/proof_policy.json"),
    Path("crates/norn-checker/tests/fixtures/v2/treasury.json"),
    Path("crates/norn-kernel/src/action_commit/v2_commit.rs"),
    Path("crates/norn-kernel/src/action_commit/v2_witness.rs"),
)


def capture(root, target=None):
    hashes = {}
    for path in SOURCES:
        source = root / path
        if source.resolve() != root.resolve() / path:
            raise ValueError(f"{path} must not be a symlink")
        data = source.read_bytes()
        hashes[str(path)] = hashlib.sha256(data).hexdigest()
        if target is not None:
            dest = target / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
    return hashes


if __name__ == "__main__":
    root, target = map(Path, sys.argv[1:])
    hashes = capture(root, target)
    (target / DIR / "snapshot.json").write_text(json.dumps(hashes, sort_keys=True))
