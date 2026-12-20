from pathlib import Path
import subprocess
import sys

import libraries


REGISTRY = (
    ("Trace", "matched_run", libraries.SIMULATION, "Cslib.LTS.IsSimulation.sim_trace", "theorem"),
    ("Trace", "refinements_compose", libraries.SIMULATION, "Cslib.LTS.IsSimulation.comp", "theorem"),
    ("Trace", "trace_result", "Cslib.Foundations.Semantics.LTS.Basic", "Cslib.LTS.MTr.cons_iff", "theorem"),
    ("Assurance", "admitted_journey", "Init.Core", "Relation.TransGen.trans", "theorem"),
    ("Assurance", "publish_preserves_affine_ownership", "Init.Data.List.Pairwise", "List.nodup_cons", "theorem"),
    ("Assurance", "Controls.hidden_row_cannot_change_count_or_order", "Init.Data.List.Lemmas", "List.filterMap_append", "theorem"),
    *((owner, name, "Init.WF", declaration, kind)
      for owner, name in (
          ("Assurance", "progress_by_decreasing_rank"),
          ("Composition", "feature_completeness"),
          ("Composition", "fair_descent"),
      )
      for declaration, kind in (("measure", "definition"), ("WellFounded.induction", "theorem"))),
)
LOCAL = (
    ("Counterexamples", "Counterexamples.base_guarantees", "Composition", "compose_engine"),
    *(("Composition", "compose_engine", "Composition", law) for law in
      ("admission_soundness", "execution_refinement", "observer_noninterference",
       "feature_completeness", "accepted_progress")),
    ("Composition", "observer_noninterference", "Trace", "matched_run"),
    ("Composition", "observer_noninterference", "Composition", "observation_simulation"),
    ("Composition", "observer_noninterference", "Composition", "aligned_histories"),
    ("Composition", "execution_refinement", "Trace", "refinement_preserves_run"),
    ("Trace", "refinement_preserves_run", "Trace", "matched_run"),
    ("Trace", "matched_run", "Trace", "trace_result"),
    ("Trace", "matched_run", "Trace", "enabled_trace"),
    ("Trace", "input_only_simulation_can_change_the_answer", "Trace", "refinement_iff_simulation"),
    ("Composition", "accepted_progress", "Assurance", "progress_by_decreasing_rank"),
    ("Composition", "accepted_progress", "Composition", "fair_descent"),
)
LINKS = tuple((owner, name, origin, "Norn.Assurance." + dependency, "theorem")
              for owner, name, origin, dependency in LOCAL)
UNUSED = (
    ("Assurance", "admitted_journey", libraries.SIMULATION, "Cslib.LTS.IsSimulation.sim_trace", "theorem"),
    ("Trace", "matched_run", "Init.Core", "Relation.TransGen.trans", "theorem"),
)


def expected_rows(entries):
    return [{"module": owner, "consumer": "Norn.Assurance." + name, "origin": origin,
             "constant": constant, "kind": kind} for owner, name, origin, constant, kind in entries]


def expected():
    return {"libraries": libraries.pin(), "kernel_replay": "leanchecker --fresh Audit",
            "direct_uses": expected_rows(REGISTRY), "local_uses": expected_rows(LINKS),
            "rejected_unused_imports": expected_rows(UNUSED),
            "scope": "compiled proof term references", "implementation_correspondence": "unknown"}


def probes():
    seen = set()
    for demanded, entries in ((True, REGISTRY + LINKS), (False, UNUSED)):
        for row in expected_rows(entries):
            pair = (row["consumer"], row["constant"])
            if pair in seen:
                raise ValueError(f"duplicate upstream probe: {pair}")
            seen.add(pair)
            yield " ".join(pair), " ".join([*row.values(), str(demanded).lower()])


def validate(lines):
    expected_lines = [line for _, line in probes()]
    if lines != expected_lines:
        for index, (actual, wanted) in enumerate(zip(lines, expected_lines)):
            if actual != wanted:
                raise ValueError(f"dependency {index}: expected {wanted}, got {actual}")
        raise ValueError(f"expected {len(expected_lines)} inspected uses and controls, got {len(lines)}")
    return expected()


def audit():
    Path("probes.txt").write_text("".join(pair + "\n" for pair, _ in probes()))
    root = Path(subprocess.check_output(["lean", "--print-prefix"], text=True).strip())
    subprocess.run([root / "bin/leanchecker", "--fresh", "Audit"], check=True, stdout=sys.stderr, timeout=300)
    result = subprocess.run(["lean", "ProofUses.lean"], text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, timeout=90)
    try:
        result.check_returncode()
        return validate(result.stdout.splitlines())
    except (ValueError, subprocess.CalledProcessError):
        print(result.stdout, file=sys.stderr)
        raise
