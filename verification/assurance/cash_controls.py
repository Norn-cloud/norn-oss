from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess
from typing import NamedTuple

from audit import ALLOWED_AXIOMS, lean_code, parse_axiom_report


NAMESPACE = "Norn.Assurance.Cash"
DECL_RE = re.compile(r"^(theorem|def|structure|inductive|abbrev|end)\s+([\w.]+)")
FORBIDDEN_TOKEN_RE = re.compile(r"\b(?:sorry|admit|native_decide)\b")
CUSTOM_AXIOM_RE = re.compile(r"(?im)^\s*(?:(?:private|protected|unsafe|noncomputable)\s+)*axiom\s+([^\s:]+)")


class Fault(NamedTuple):
    function: str
    before: str
    after: str
    theorem: str
    promise: str
    dropped_theorems: tuple[str, ...]
    witnesses: tuple[str, ...]
    proof: str


FAULTS = {
    "expand_minor_band": Fault(
        function="classify",
        before="else if difference ≤ p.minor then .minor else .major",
        after="else if difference ≤ p.maximum then .minor else .major",
        theorem="band_correct",
        promise="ExecutionRefinement",
        dropped_theorems=(
            "band_correct",
            "decision_refinement",
            "execution_projection",
            "stage_projection",
            "reply_projection",
            "balance_preserved",
        ),
        witnesses=(
            "expand_minor_band_refutes_band_correct",
            "expand_minor_band_breaks_execution_refinement",
        ),
        proof="\n".join([
            "theorem expand_minor_band_refutes_band_correct :",
            "    ¬ ∀ (p : Policy) (balance counted : Nat),",
            "      classify p balance counted = permittedBand p balance counted := by",
            "  intro correct",
            "  have mismatch : Band.minor = .major := correct compiled 0 5001",
            "  cases mismatch",
            "",
            "theorem expand_minor_band_breaks_execution_refinement :",
            "    ¬ model.ExecutionRefinement := by",
            "  intro refined",
            "  have live : model.reachable compiled ⟨0, []⟩ :=",
            "    Reachable.start ⟨Nat.zero_le _, rfl⟩",
            "  obtain ⟨account, represented, _, histories⟩ := refined compiled ⟨rfl, rfl⟩ _ live",
            "  have chosen : (0, Stage.opened) = account := represented",
            "  have agreement := (histories [.beginCount, .reconcile 5001]).1",
            "  rw [← chosen] at agreement",
            "  have actual : history (execute compiled) ⟨0, []⟩ [.beginCount, .reconcile 5001] =",
            "      [.started, .recorded .minor] := by decide",
            "  have required : history (reference compiled) (0, .opened) [.beginCount, .reconcile 5001] =",
            "      [.started, .varianceOutOfBand] := by decide",
            "  have impossible := actual.symm.trans (agreement.trans required)",
            "  cases impossible",
        ]),
    ),
    "accept_major_variance": Fault(
        function="decideRequest",
        before="if band = .major then (none, .varianceOutOfBand)",
        after="if false then (none, .varianceOutOfBand)",
        theorem="decision_refinement",
        promise="ExecutionRefinement",
        dropped_theorems=(
            "decision_refinement",
            "execution_projection",
            "stage_projection",
            "reply_projection",
            "balance_preserved",
        ),
        witnesses=(
            "accept_major_variance_refutes_decision_refinement",
            "accept_major_variance_breaks_execution_refinement",
        ),
        proof="\n".join([
            "theorem accept_major_variance_refutes_decision_refinement :",
            "    ¬ ∀ (p : Policy) (d : Disk) (i : Command),",
            "      project d (decideRequest p d i) = specified p d.balance d.current i := by",
            "  intro refined",
            "  have different : project ⟨0, [.counting]⟩",
            "      (decideRequest compiled ⟨0, [.counting]⟩ (.reconcile 5001)) ≠",
            "      specified compiled 0 .counting (.reconcile 5001) := by decide",
            "  exact different (refined compiled ⟨0, [.counting]⟩ (.reconcile 5001))",
            "",
            "theorem accept_major_variance_breaks_execution_refinement :",
            "    ¬ model.ExecutionRefinement := by",
            "  intro refined",
            "  have live : model.reachable compiled ⟨0, []⟩ :=",
            "    Reachable.start ⟨Nat.zero_le _, rfl⟩",
            "  obtain ⟨account, represented, _, histories⟩ := refined compiled ⟨rfl, rfl⟩ _ live",
            "  have chosen : (0, Stage.opened) = account := represented",
            "  have agreement := (histories [.beginCount, .reconcile 5001]).1",
            "  rw [← chosen] at agreement",
            "  have actual : history (execute compiled) ⟨0, []⟩ [.beginCount, .reconcile 5001] =",
            "      [.started, .recorded .major] := by decide",
            "  have required : history (reference compiled) (0, .opened) [.beginCount, .reconcile 5001] =",
            "      [.started, .varianceOutOfBand] := by decide",
            "  have impossible := actual.symm.trans (agreement.trans required)",
            "  cases impossible",
        ]),
    ),
    "drop_committed_stage": Fault(
        function="append",
        before="| some next => { d with journal := next :: d.journal }",
        after="| some _ => d",
        theorem="append_projection",
        promise="ExecutionRefinement",
        dropped_theorems=(
            "append_projection",
            "execution_projection",
            "stage_projection",
            "reply_projection",
            "balance_preserved",
        ),
        witnesses=(
            "drop_committed_stage_refutes_append_projection",
            "drop_committed_stage_breaks_execution_refinement",
        ),
        proof="\n".join([
            "theorem drop_committed_stage_refutes_append_projection :",
            "    ¬ ∀ (d : Disk) (s : Option Stage),",
            "      view (append d s) = (d.balance, s.getD d.current) := by",
            "  intro projected",
            "  have mismatch : Stage.opened = .counting :=",
            "    congrArg Prod.snd (projected ⟨0, []⟩ (some .counting))",
            "  cases mismatch",
            "",
            "theorem drop_committed_stage_breaks_execution_refinement :",
            "    ¬ model.ExecutionRefinement := by",
            "  intro refined",
            "  have live : model.reachable compiled ⟨0, []⟩ :=",
            "    Reachable.start ⟨Nat.zero_le _, rfl⟩",
            "  obtain ⟨account, represented, _, histories⟩ := refined compiled ⟨rfl, rfl⟩ _ live",
            "  have chosen : (0, Stage.opened) = account := represented",
            "  have agreement := (histories [.beginCount, .read]).1",
            "  rw [← chosen] at agreement",
            "  change [Reply.started, .stage .opened] = [.started, .stage .counting] at agreement",
            "  cases agreement",
        ]),
    ),
    "release_secret_without_permission": Fault(
        function="releases",
        before="[.release (permittedBand p d.balance amount)]",
        after="[.secret d.balance]",
        theorem="release_authorized",
        promise="ObserverNoninterference",
        dropped_theorems=("release_authorized",),
        witnesses=(
            "release_secret_without_permission_refutes_release_authorized",
            "release_secret_without_permission_breaks_noninterference",
        ),
        proof="\n".join([
            "theorem release_secret_without_permission_refutes_release_authorized :",
            "    ¬ ∀ (d : Disk) (i : Command) (v : Signal),",
            "      v ∈ releases compiled d i → Permitted compiled d i v := by",
            "  intro authorized",
            "  have member : Signal.secret 0 ∈ releases compiled ⟨0, [.counting]⟩ (.reconcile 0) :=",
            "    List.Mem.head []",
            "  obtain ⟨_, _, _, _, _, bad⟩ :=",
            "    authorized ⟨0, [.counting]⟩ (.reconcile 0) (.secret 0) member",
            "  cases bad",
            "",
            "theorem release_secret_without_permission_breaks_noninterference :",
            "    ¬ model.ObserverNoninterference := by",
            "  intro secure",
            "  have start : model.reachable compiled ⟨0, []⟩ :=",
            "    Reachable.start ⟨Nat.zero_le _, rfl⟩",
            "  have counting : model.reachable compiled ⟨0, [.counting]⟩ :=",
            "    Reachable.next start ⟨.beginCount, rfl⟩",
            "  have member : Signal.secret 0 ∈ model.releases compiled () ⟨0, [.counting]⟩ (.reconcile 0) :=",
            "    List.Mem.head []",
            "  obtain ⟨_, _, _, _, _, bad⟩ :=",
            "    secure.2.2.1 compiled ⟨rfl, rfl⟩ () ⟨0, [.counting]⟩ counting (.reconcile 0) (.secret 0) member",
            "  cases bad",
        ]),
    ),
}

REPLACEMENTS = {
    name: (fault.before, fault.after, fault.theorem)
    for name, fault in FAULTS.items()
}


def declarations(source):
    lines = source.splitlines()
    starts = [
        (i, match[1], match[2])
        for i, line in enumerate(lines)
        if (match := DECL_RE.match(line))
    ]
    if not starts or starts[-1][1] != "end" or starts[-1][2] != NAMESPACE:
        raise ValueError(f"expected closing namespace {NAMESPACE}")
    spans = []
    seen = set()
    for idx, (start, kind, name) in enumerate(starts):
        end = starts[idx + 1][0] if idx + 1 < len(starts) else len(lines)
        if kind != "end":
            if name in seen:
                raise ValueError(f"duplicate declaration {name}")
            seen.add(name)
        spans.append((kind, name, start, end))
    return lines, spans


def change(source, before, after, function=None):
    if not before or before == after or source.count(before) != 1:
        raise ValueError("cash mutation site changed")
    if function is not None:
        lines, spans = declarations(source)
        matches = [(start, end) for kind, name, start, end in spans if kind == "def" and name == function]
        if len(matches) != 1:
            raise ValueError(f"missing mutated function {function}")
        start, end = matches[0]
        if "\n".join(lines[start:end]).count(before) != 1:
            raise ValueError(f"mutation site outside {function}")
    return source.replace(before, after)


def isolate(source, dropped):
    lines, spans = declarations(source)
    wanted = set(dropped)
    if len(wanted) != len(dropped):
        raise ValueError("duplicate dropped theorem")
    theorems = {name: (start, end) for kind, name, start, end in spans if kind == "theorem"}
    missing = wanted - theorems.keys()
    if missing:
        raise ValueError(f"missing dropped theorem: {sorted(missing)}")
    skip = set()
    for name in dropped:
        start, end = theorems[name]
        skip.update(range(start, end))
    return "\n".join(line for idx, line in enumerate(lines) if idx not in skip) + "\n"


def counterexample_source(source, name, fault):
    changed = change(source, fault.before, fault.after, fault.function)
    isolated = isolate(changed, fault.dropped_theorems)
    if fault.after not in isolated or fault.before in isolated:
        raise ValueError(f"{name}: mutated function not preserved")
    closing = f"end {NAMESPACE}\n"
    if not isolated.endswith(closing):
        raise ValueError(f"{name}: missing closing namespace")
    witness_names = [f"{NAMESPACE}.{witness}" for witness in fault.witnesses]
    proof_code = lean_code(fault.proof)
    declared = set(re.findall(r"(?m)^theorem (\w+)", proof_code))
    if declared != set(fault.witnesses):
        raise ValueError(f"{name}: witness declarations disagree")
    axioms = "\n".join(f"#print axioms {witness}" for witness in witness_names)
    generated = isolated[:-len(closing)] + "\n" + fault.proof + "\n\n" + closing + "\n" + axioms + "\n"
    stripped = lean_code(generated)
    if FORBIDDEN_TOKEN_RE.search(stripped):
        raise ValueError(f"{name}: forbidden proof construct in counterexample")
    if CUSTOM_AXIOM_RE.search(stripped):
        raise ValueError(f"{name}: custom axiom in counterexample")
    return generated


def mutants(source):
    result = {}
    for name, fault in FAULTS.items():
        mutated = change(source, fault.before, fault.after, fault.function)
        counterexample = counterexample_source(source, name, fault)
        result[name] = {
            "counterexample_sha256": hashlib.sha256(counterexample.encode()).hexdigest(),
            "dropped_theorems": list(fault.dropped_theorems),
            "evidence": "checked-counterexample",
            "function": fault.function,
            "mutant_sha256": hashlib.sha256(mutated.encode()).hexdigest(),
            "promise": fault.promise,
            "theorem": fault.theorem,
            "witnesses": [f"{NAMESPACE}.{witness}" for witness in fault.witnesses],
        }
    if len({item["mutant_sha256"] for item in result.values()}) != len(FAULTS):
        raise ValueError("duplicate cash mutants")
    if len({item["counterexample_sha256"] for item in result.values()}) != len(FAULTS):
        raise ValueError("duplicate cash counterexamples")
    return result


def check(source, index, name, fault):
    generated = counterexample_source(source, name, fault)
    path = Path(f"CashFault{index}.lean")
    path.write_text(generated)
    try:
        result = subprocess.run(["lean", path.name], text=True, capture_output=True, timeout=120)
    finally:
        path.unlink(missing_ok=True)
    output = result.stdout + result.stderr
    if result.returncode != 0:
        raise ValueError(f"{name}: counterexample failed to check\n{output}")
    if re.search(r"(?im)^.*\b(?:error|warning):.*$", output):
        raise ValueError(f"{name}: counterexample emitted diagnostics\n{output}")
    parsed = parse_axiom_report(output)
    expected = {f"{NAMESPACE}.{witness}" for witness in fault.witnesses}
    if set(parsed) != expected:
        raise ValueError(f"{name}: witness axiom report mismatch: {sorted(set(parsed) ^ expected)}\n{output}")
    unexpected = {
        decl: sorted(axioms - ALLOWED_AXIOMS)
        for decl, axioms in parsed.items()
        if axioms - ALLOWED_AXIOMS
    }
    if unexpected:
        raise ValueError(f"{name}: unexpected axioms {unexpected}\n{output}")


if __name__ == "__main__":
    source = Path("CashShift.lean").read_text()
    with ThreadPoolExecutor(max_workers=2) as pool:
        tasks = [
            pool.submit(check, source, i, name, fault)
            for i, (name, fault) in enumerate(FAULTS.items())
        ]
        failures = [str(error) for task in tasks if (error := task.exception()) is not None]
        if failures:
            raise ValueError("\n".join(failures))
    print(json.dumps(mutants(source), sort_keys=True))
