from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from graphlib import TopologicalSorter
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

_HERE = str(Path(__file__).resolve().parent)
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import libraries
from audit import lean_code
from snapshot import LEAN


def graph(sources):
    if set(sources) != set(LEAN):
        raise ValueError("missing or unexpected proof module")
    result = {}
    for name, source in sources.items():
        deps = set()
        external = []
        for line in lean_code(source.decode()).splitlines():
            if not re.search(r"\bimport\b", line):
                continue
            if line in {"import " + module for module in libraries.IMPORTS.get(name, ())}:
                external.append(line.removeprefix("import "))
                continue
            match = re.fullmatch(r"import ([A-Za-z][A-Za-z0-9]*)", line)
            if not match or match[1] not in {*sources, "Std"} or match[1] == "Audit":
                raise ValueError(f"{name}: unsupported or unregistered import {line}")
            if match[1] != "Std":
                deps.add(match[1])
        if tuple(external) != libraries.IMPORTS.get(name, ()):
            raise ValueError(f"{name}: missing, reordered or duplicate upstream imports")
        result[name] = sorted(deps)
    return result


def sha(data):
    return hashlib.sha256(data).hexdigest()


def manifest(sources, version, library=None):
    imports = graph(sources)
    modules = {}
    for name in TopologicalSorter(imports).static_order():
        dependencies = {dep: modules[dep]["key"] for dep in imports[name]}
        material = [name, version, sha(sources[name]), dependencies]
        if name in libraries.IMPORTS:
            material.append(libraries.pin() if library is None else library)
        key = sha(json.dumps(material, sort_keys=True, separators=(",", ":")).encode())
        modules[name] = {"imports": imports[name], "key": key}
        if name in libraries.IMPORTS:
            modules[name]["upstream"] = list(libraries.IMPORTS[name])
    if set(modules) - {"Audit"} != {d for deps in imports.values() for d in deps}:
        raise ValueError("every proof module must feed the axiom audit")
    return modules


def check_locality(sources, version, modules):
    cases = {
        "Trace": {"Trace", "Assurance", "Composition", "Counterexamples", "Audit"},
        "Interfaces": {"Interfaces", "Domains", "Adaptive", "Audit"},
        "Domains": {"Domains", "Adaptive", "Audit"},
        "Adaptive": {"Adaptive", "Audit"},
        "Rules": {"Rules", "Composition", "Counterexamples", "Audit"},
        "Counterexamples": {"Counterexamples", "Audit"},
    }
    trace_import = f"import {libraries.SIMULATION}".encode()
    for name, variant in (
        ("Trace", sources["Trace"].replace(trace_import, b"")),
        ("Trace", trace_import + b"\n" + sources["Trace"]),
        ("Domains", b"/- -/ " + trace_import + b"\n" + sources["Domains"]),
        ("Trace", sources["Trace"].replace(trace_import, b"import Mathlib.Order.Preorder.Finite")),
    ):
        try:
            graph({**sources, name: variant})
        except ValueError:
            continue
        raise ValueError(f"{name}: accepted a modified upstream import")
    replacement = manifest(sources, version, {**libraries.pin(), "mathlib": "0" * 40})
    changed = {name for name in modules if modules[name]["key"] != replacement[name]["key"]}
    if changed != cases["Trace"]:
        raise ValueError("the upstream proof lock changed the wrong module keys")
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


class ModulesTest(unittest.TestCase):
    def test_meta_core_manifest_and_locality(self):
        base = Path(__file__).resolve().parent
        version = (base / "../kernel-l1/lean-toolchain").read_text().strip().removeprefix("leanprover/lean4:v")
        sources = {name: (base / (name + ".lean")).read_bytes() for name in LEAN}
        built = manifest(sources, version)
        self.assertEqual(set(built), set(LEAN))
        check_locality(sources, version, built)


if __name__ == "__main__":
    sources = {name: Path(name + ".lean").read_bytes() for name in LEAN}
    modules = manifest(sources, sys.argv[1])
    check_locality(sources, sys.argv[1], modules)
    build(modules)
    Path("modules.json").write_text(json.dumps(modules, sort_keys=True))
