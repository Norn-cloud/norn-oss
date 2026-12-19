from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess


REPLACEMENTS = {
    "expand_minor_band": (
        "else if difference ≤ p.minor then .minor else .major",
        "else if difference ≤ p.maximum then .minor else .major",
        "band_correct",
    ),
    "accept_major_variance": (
        "if band = .major then (none, .varianceOutOfBand)",
        "if false then (none, .varianceOutOfBand)",
        "decision_refinement",
    ),
    "drop_committed_stage": (
        "| some next => { d with journal := next :: d.journal }",
        "| some _ => d",
        "append_projection",
    ),
    "release_secret_without_permission": (
        "[.release (permittedBand p d.balance amount)]",
        "[.secret d.balance]",
        "release_authorized",
    ),
}


def change(source, before, after):
    if not before or before == after or source.count(before) != 1:
        raise ValueError("cash mutation site changed")
    return source.replace(before, after)


def mutants(source):
    return {
        name: {
            "mutant_sha256": hashlib.sha256(change(source, before, after).encode()).hexdigest(),
            "theorem": theorem,
        }
        for name, (before, after, theorem) in REPLACEMENTS.items()
    }


def check(source, index, mutation):
    before, after, theorem = mutation
    changed = change(source, before, after)
    path = Path(f"CashFault{index}.lean")
    path.write_text(changed)
    declarations = [(n, match[1]) for n, line in enumerate(changed.splitlines(), 1)
                    if (match := re.match(r"^(?:theorem|def|structure|inductive|abbrev|end)\s+(\w+)", line))]
    start, = (n for n, name in declarations if name == theorem)
    end = next(n for n, _ in declarations if n > start)
    result = subprocess.run(["lean", path.name], text=True, capture_output=True, timeout=120)
    output = result.stdout + result.stderr
    errors = re.findall(rf"(?m)^{re.escape(path.name)}:(\d+):\d+:\s*error:\s*([^\n]*)", output)
    proof_error = r"(?i)(unsolved goals|(?:application )?type mismatch|tactic .?rfl.? failed)"
    if result.returncode != 1 or not errors or not all(
        start <= int(line) < end and re.search(proof_error, message) for line, message in errors
    ):
        raise ValueError(f"{theorem}: expected rejection at the named proof obligation\n{output}")


if __name__ == "__main__":
    source = Path("CashShift.lean").read_text()
    with ThreadPoolExecutor(max_workers=2) as pool:
        tasks = [pool.submit(check, source, i, fault) for i, fault in enumerate(REPLACEMENTS.values())]
        for task in tasks:
            task.result()
    print(json.dumps(mutants(source), sort_keys=True))
