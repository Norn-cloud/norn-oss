#!/usr/bin/env python3
"""Negative canaries for the hosted timers and approval fencing models.

Each variant removes one mechanism of the design and must
be refuted: Veil must report a violation of the named invariant. Each witness is a
reachability probe written as an invariant that must also be violated, so the checked
invariants are not vacuous.

This script checks that manifest.json, the model sources, promoted-gates.json and
coverage-v1/model-mutants.json agree, and that the committed conformance traces were
generated from the current models (generate_traces.py) and are replayed by the conformance
gate. scripts/check_models.py runs every variant and witness on Veil in the
`verification:models` lane (verification group) of every ready pull request and merge-queue plan.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
GATES = ROOT / "verification/coverage-v1/promoted-gates.json"
MUTANTS = ROOT / "verification/coverage-v1/model-mutants.json"


class CanaryError(Exception):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise CanaryError(message)


CONFORMANCE_COMMAND = ("cargo test --locked -p norn-cell-do --test suites -- hosted_timers_quint:: approval_fencing_quint::")


def check_command(model: dict, check: dict) -> str:
    step = (f"--init {check['init']} " if "init" in check else "") + (
        f"--step {check['step']} " if "step" in check else "")
    if check.get("mode") == "simulate":
        return (
            f"quint run verification/hosted-timers-v1/{model['path']} {step}"
            f"--invariant {' '.join(check['invariants'])} --max-steps {check['maxSteps']} "
            f"--max-samples {check['samples']} --seed {check['seed']}"
        )
    if "proofs" in check:
        return (
            f"quint verify --backend veil verification/hosted-timers-v1/{model['path']} "
            f"{step}--invariants {' '.join(check['invariants'])} --proofs verification/hosted-timers-v1/{check['proofs']}"
        )
    return (
        f"quint verify --backend veil verification/hosted-timers-v1/{model['path']} "
        f"{step}--invariants {' '.join(check['invariants'])} --symbolic --max-steps {check['maxSteps']}"
    )


def action_line(source: str, name: str) -> str:
    found = re.findall(rf"^\s*(action {re.escape(name)} = .+)$", source, re.MULTILINE)
    require(len(found) == 1, f"action {name} must be defined on one line")
    return found[0].strip()


def check_static(manifest: dict) -> list[tuple[str, list[str]]]:
    """Check the manifest against the models and gates; return the runs to refute."""
    require(manifest.get("schemaVersion") == "norn.verification.hosted-timers-v1/1", "unknown manifest schema")
    require(manifest.get("quint") == "0.35.0" and manifest.get("backend") == "veil", "unpinned tool versions")
    gates = {gate["id"]: gate for gate in json.loads(GATES.read_text(encoding="utf-8"))["gates"]}
    runs: list[tuple[str, list[str]]] = []
    conformance = gates.get(manifest.get("conformanceGate", ""))
    require(conformance is not None and conformance["command"] == CONFORMANCE_COMMAND
            and conformance["evidenceKind"] == "rust-tests",
            "the conformance gate is missing or does not run both trace tests")
    index = json.loads((HERE / "traces/index.json").read_text(encoding="utf-8"))
    for model in manifest["models"]:
        relative = Path(model["path"])
        require(not relative.is_absolute() and ".." not in relative.parts, f"bad model path {relative}")
        path = HERE / relative
        require(path.is_file(), f"missing model {relative}")
        source = path.read_text(encoding="utf-8")
        require(re.search(rf"^module {re.escape(model['module'])} \{{", source, re.MULTILINE) is not None,
                f"{relative}: module {model['module']} not found")

        def defined(kind: str, name: str) -> bool:
            return re.search(rf"^\s*{kind} {re.escape(name)}\b", source, re.MULTILINE) is not None

        invariants = model["invariants"]
        require(invariants and len(invariants) == len(set(invariants)), f"{relative}: invariants must be unique")
        for name in invariants:
            require(defined("def", name), f"{relative}: invariant {name} not defined")
        typecheck = gates.get(f"{path.stem}-quint-typecheck")
        require(typecheck is not None and typecheck["command"] == f"quint typecheck verification/hosted-timers-v1/{model['path']}",
                f"{path.stem}-quint-typecheck: missing or disagrees with the manifest")
        checked = []
        proved: dict[str, dict] = {}
        for check in model["checks"]:
            gate = gates.get(check["gate"])
            require(gate is not None, f"{check['gate']}: no promoted gate")
            require(gate["command"] == check_command(model, check), f"{check['gate']}: gate command disagrees with the manifest")
            results = [] if check.get("mode") == "simulate" else [f"target/verification-results/{check['gate']}.json"]
            require(gate["resultArtifacts"] == results, f"{check['gate']}: result artifact disagrees with the manifest")
            require(gate["profile"] == check["profile"], f"{check['gate']}: profile disagrees with the manifest")
            require("step" not in check or defined("action", check["step"]), f"{check['gate']}: step not defined")
            require("init" not in check or defined("action", check["init"]), f"{check['gate']}: init not defined")
            if check.get("mode") != "simulate":
                checked += check["invariants"]
            if "proofs" in check:
                require((HERE / check["proofs"]).is_file(), f"{check['gate']}: proof file missing")
                proved.update({name: check for name in check["invariants"]})
        require(sorted(set(checked) - {"typeOk"}) == sorted(set(invariants) - {"typeOk"}),
                f"{relative}: every invariant must be gated exactly as declared")
        refuted = set()
        for variant in model["variants"]:
            require(variant["invariant"] in invariants, f"{relative}: variant checks an ungated invariant")
            require(defined("action", variant["step"]), f"{relative}: step {variant['step']} not defined")
            init = variant.get("init", "init")
            require(defined("action", init), f"{relative}: init {init} not defined")
            require(variant["step"] != "step" or init != "init", f"{relative}: a variant must change the design")
            require(variant.get("meaning", "").strip() != "", f"{relative}: variant needs a meaning")
            refuted.add(variant["invariant"])
            label = f"{path.stem}-{variant['step']}-{init}-{variant['invariant']}"
            check = proved.get(variant["invariant"])
            if check is not None:
                require(init == check.get("init", "init"), f"{relative}: a proved variant keeps its check's init")
                base = check.get("step", "step")
                original, mutant = action_line(source, base), action_line(source, variant["step"])
                require(source.count(original) == 1, f"{relative}: action {base} must occur once")
                replaced = f"action {base} = " + mutant.split(" = ", 1)[1]
                runs.append((label, {"id": variant["step"], "invariant": variant["invariant"],
                                     "replace": {"from": original, "to": replaced}}))
            else:
                runs.append((label, {"id": variant["step"], "invariant": variant["invariant"], "init": init,
                                     "step": variant["step"], "maxSteps": variant["maxSteps"]}))
        missing = sorted(set(invariants) - {"typeOk"} - refuted)
        require(not missing, f"{relative}: invariants without a refuted variant: {missing}")
        for witness in model["witnesses"]:
            name = witness["invariant"]
            require(name.startswith("witness") and defined("def", name), f"{relative}: witness {name} not defined")
            init, step = witness.get("init", "init"), witness.get("step", "step")
            require(defined("action", init) and defined("action", step), f"{relative}: witness {name} init/step")
            label = f"{path.stem}-witness-{name}"
            simulated = {key: witness[key] for key in ("samples", "seed") if key in witness}
            runs.append((label, {"id": name, "witness": name, "init": init, "step": step,
                                 "maxSteps": witness["maxSteps"], **simulated}))
        # The conformance traces are this model's, as it is now.
        profile = model["conformance"]
        for key in ("init", "step"):
            require(defined("action", profile[key]), f"{relative}: conformance {key} not defined")
        require(defined("def", profile["invariant"]), f"{relative}: conformance invariant not defined")
        require((ROOT / profile["test"]).is_file(), f"{relative}: conformance test {profile['test']} missing")
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        entries = [entry for entry in index["traces"] if entry["model"] == model["path"]]
        require(len(entries) == profile["seeds"], f"{relative}: {len(entries)} traces, {profile['seeds']} declared")
        for entry in entries:
            trace = HERE / "traces" / entry["file"]
            require(entry["modelSha256"] == digest,
                    f"{entry['file']}: generated from another model; rerun generate_traces.py")
            require(trace.is_file() and hashlib.sha256(trace.read_bytes()).hexdigest() == entry["traceSha256"],
                    f"{entry['file']}: missing or edited")
    require(len({label for label, _ in runs}) == len(runs), "duplicate canary label")
    return runs


def check_mutants(manifest: dict, runs: list[tuple[str, dict]]) -> None:
    """Every declared variant and witness is run by check_models.py with the same step and bound."""
    declared = json.loads(MUTANTS.read_text(encoding="utf-8"))["gates"]
    entries = []
    for model in manifest["models"]:
        for check in model["checks"]:
            if check.get("mode") != "simulate":
                entries += [
                    {key: entry[key] for key in ("id", "invariant", "witness", "init", "step", "maxSteps", "replace", "samples", "seed")
                     if key in entry}
                    for entry in declared.get(check["gate"], [])
                ]
    for label, run in runs:
        require(run in entries, f"{label}: not in model-mutants.json as declared here")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--static", action="store_true", help="accepted for compatibility; every run is static")
    parser.parse_args()
    try:
        manifest = json.loads((HERE / "manifest.json").read_text(encoding="utf-8"))
        runs = check_static(manifest)
        check_mutants(manifest, runs)
    except CanaryError as error:
        print(f"[fail] {error}", file=sys.stderr)
        return 1
    print(f"hosted-timers-v1: {len(runs)} canaries declared, consistent, and run by scripts/check_models.py")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
