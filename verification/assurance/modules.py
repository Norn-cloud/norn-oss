from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from graphlib import TopologicalSorter
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

from snapshot import LEAN


GENERATED = ("Inputs", "VersionScanSource")


def graph(sources):
    if set(sources) != set(LEAN) | set(GENERATED):
        raise ValueError("missing or unexpected proof module")
    result = {}
    for name, source in sources.items():
        deps = set()
        for line in source.decode().splitlines():
            if not re.match(r"^\s*(?:(?:public|meta)\s+)*import\b", line):
                continue
            match = re.fullmatch(r"import ([A-Za-z][A-Za-z0-9]*)", line)
            if not match or match[1] not in {*sources, "Std"} or match[1] == "Audit":
                raise ValueError(f"{name}: unsupported or unregistered import {line}")
            if match[1] != "Std":
                deps.add(match[1])
        result[name] = sorted(deps)
    return result


def sha(data):
    return hashlib.sha256(data).hexdigest()


def manifest(sources, version):
    imports = graph(sources)
    modules = {}
    for name in TopologicalSorter(imports).static_order():
        dependencies = {dep: modules[dep]["key"] for dep in imports[name]}
        material = [name, version, sha(sources[name]), dependencies]
        key = sha(json.dumps(material, sort_keys=True, separators=(",", ":")).encode())
        modules[name] = {"imports": imports[name], "key": key}
    if set(modules) - {"Audit"} != {d for deps in imports.values() for d in deps}:
        raise ValueError("every proof module must feed the axiom audit")
    return modules


def check_locality(sources, version, modules):
    cases = {
        "Booking": {"Booking", "Audit"},
        "Frontier": {"Frontier", "Audit"},
        "StorageLink": {"StorageLink", "Delivery", "Checkpoint", "CheckpointSwap", "Audit"},
        "Checkpoint": {"Checkpoint", "CheckpointSwap", "Audit"},
        "Adaptive": {"Adaptive", "CheckpointSwap", "Audit"},
        "Probes": {"Probes", "VersionScanSource", "VersionScan", "Audit"},
        "Subscription": {"Subscription", "Delivery", "Audit"},
        "Reachability": {"Reachability", "Shortest", "RankBridge", "Audit"},
        "CashProof": {"CashProof", "Counterexamples", "Audit"},
    }
    for edited, expected in cases.items():
        updated = manifest({**sources, edited: sources[edited] + b"\n"}, version)
        changed = {name for name in modules if modules[name]["key"] != updated[name]["key"]}
        if changed != expected:
            raise ValueError(f"{edited} changed the wrong module keys: {sorted(changed ^ expected)}")


def compile_module(name):
    result = subprocess.run(["lean", "-j1", "-o", f"{name}.olean", f"{name}.lean"],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=180)
    return result.returncode, result.stdout


def build(modules):
    imports = {name: data["imports"] for name, data in modules.items() if name != "Audit"}
    pending = TopologicalSorter(imports)
    pending.prepare()
    jobs, failures, logs = {}, set(), {}
    with ThreadPoolExecutor(max_workers=4) as pool:
        while pending.is_active():
            for name in pending.get_ready():
                if failures.intersection(imports[name]):
                    failures.add(name)
                    pending.done(name)
                else:
                    jobs[pool.submit(compile_module, name)] = name
            if jobs:
                for job in wait(jobs, return_when=FIRST_COMPLETED).done:
                    name = jobs.pop(job)
                    status, logs[name] = job.result()
                    if status:
                        failures.add(name)
                    pending.done(name)
    Path("build.log").write_bytes(b"\n".join(logs[name] for name in sorted(logs)))
    if failures or set(logs) != set(imports):
        raise SystemExit("failed or blocked Lean modules: " + ", ".join(sorted(failures)))


if __name__ == "__main__":
    sources = {name: Path(name + ".lean").read_bytes() for name in (*LEAN, *GENERATED)}
    modules = manifest(sources, sys.argv[1])
    check_locality(sources, sys.argv[1], modules)
    build(modules)
    Path("modules.json").write_text(json.dumps(modules, sort_keys=True))
