import hashlib
import json
from pathlib import Path
import sys


DIR = Path("verification/assurance")
LEAN = (
    "Semantics",
    "Trace",
    "Interfaces",
    "Domains",
    "Adaptive",
    "Assurance",
    "Specification",
    "Rules",
    "Composition",
    "Counterexamples",
    "Audit",
)
SOURCES = (
    *(DIR / (name + ".lean") for name in LEAN),
    *(DIR / name for name in ("modules.py", "snapshot.py", "check.sh", "audit.py",
                               "libraries.py", "upstream.py", "ProofUses.lean")),
    Path("verification/kernel-l1/lean-toolchain"),
    Path("crates/norn-checker/src/proof_policy.json"),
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
