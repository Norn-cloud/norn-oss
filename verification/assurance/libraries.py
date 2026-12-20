import hashlib
import json
from pathlib import Path
import subprocess
import sys


CSLIB = "7c8f6c0f67015df29b152fdcffaf7850db2e9185"
MATHLIB = "d13f23b723b8a846827a245b89c10fc7d3f11612"
LOCK_SHA256 = "09474e57c80806b7fa33cd86ff5709d05b0d5a0da0b68d3950cf97272adbf055"
SIMULATION = "Cslib.Foundations.Semantics.LTS.Simulation"
FINITE = "Mathlib.Order.Preorder.Finite"
IMPORTS = {"Trace": (SIMULATION,), "Frontier": (FINITE,)}
PREREQUISITES = ("Mathlib.Order.Hom.Set", "Mathlib.Order.Minimal",
                 "Mathlib.Data.Set.Finite.Basic", "Mathlib.Order.SetNotation",
                 "Mathlib.Data.Set.CoeSort", "Mathlib.Logic.Relation", "Mathlib.Init",
                 "Mathlib.Tactic.Common", "Batteries.Tactic.Lint.Basic")


def pin():
    return {"cslib": CSLIB, "mathlib": MATHLIB, "lake_manifest_sha256": LOCK_SHA256,
            "imports": {k: list(v) for k, v in IMPORTS.items()}}


def revisions(file):
    manifest = json.loads(file.read_bytes())
    payload = json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()
    if hashlib.sha256(payload).hexdigest() != LOCK_SHA256:
        raise ValueError("unexpected upstream package graph")
    return {item["name"]: item["rev"] for item in manifest["packages"]}


def git(path, *args):
    return subprocess.check_output(["git", "-C", path, *args], text=True, timeout=150).strip()


def clean_path(path):
    if path.resolve() != path or ":" in str(path):
        raise ValueError(f"{path}: ambiguous or indirect proof library path")


def check_tree(path, revision):
    clean_path(path)
    if (git(path, "rev-parse", "--show-toplevel") != str(path)
            or git(path, "rev-parse", "HEAD") != revision
            or git(path, "status", "--porcelain", "--untracked-files=normal")):
        raise ValueError(f"{path.name}: changed upstream sources or revision")


def fetch(path, url, revision):
    clean_path(path)
    path.mkdir(parents=True, exist_ok=False)
    git(path, "init", "--quiet")
    git(path, "remote", "add", "origin", url)
    git(path, "fetch", "--quiet", "--no-tags", "--depth=1", "origin", revision)
    git(path, "checkout", "--quiet", "--detach", "FETCH_HEAD")
    check_tree(path, revision)


def targets(path):
    return ((SIMULATION, path), (FINITE, path / ".lake/packages/mathlib"))


def prepare(path):
    toolchain = (Path(__file__).parent / "../kernel-l1/lean-toolchain").read_text().strip()
    version = toolchain.removeprefix("leanprover/lean4:v")
    env = ["env", "-u", "LEAN_SYSROOT", "-u", "LEAN_PATH", f"ELAN_TOOLCHAIN={toolchain}",
           "MATHLIB_NO_CACHE_ON_UPDATE=1", "LAKE_ARTIFACT_CACHE=0", "LAKE_RESTORE_ARTIFACTS=1",
           f"MATHLIB_CACHE_DIR={path / '.lake/mathlib-cache'}"]
    if not subprocess.check_output([*env, "lean", "--version"], text=True).startswith(f"Lean (version {version},"):
        raise ValueError("the proof libraries need the pinned Lean version")
    fetch(path, "https://github.com/leanprover/cslib", CSLIB)
    manifest = path / "lake-manifest.json"
    revisions(manifest)
    for package in json.loads(manifest.read_bytes())["packages"]:
        fetch(path / ".lake/packages" / package["name"], package["url"], package["rev"])
    for repo in (path, path / ".lake/packages/mathlib"):
        if (repo / "lean-toolchain").read_text().strip() != toolchain:
            raise ValueError(f"{repo.name}: incompatible Lean version")
    subprocess.run([*env, "lake", "exe", "cache", "get", "--repo=leanprover-community/mathlib4",
                    "--cache-from=master", *PREREQUISITES], cwd=path, check=True, stdout=sys.stderr, timeout=420)
    for module, owner in targets(path):
        target = owner / ".lake/build/lib/lean" / (module.replace(".", "/") + ".olean")
        if target.exists():
            raise ValueError(f"{module}: expected source build, found a prebuilt module")
    subprocess.run([*env, "lake", "build", SIMULATION, FINITE], cwd=path, check=True, stdout=sys.stderr, timeout=300)


def search_path(path):
    check_tree(path, CSLIB)
    packages = revisions(path / "lake-manifest.json")
    if packages.get("mathlib") != MATHLIB:
        raise ValueError("unexpected Mathlib revision")
    roots = [path]
    for name, revision in sorted(packages.items()):
        dependency = path / ".lake/packages" / name
        check_tree(dependency, revision)
        roots.append(dependency)
    libraries = {root: root / ".lake/build/lib/lean" for root in roots}
    for directory in libraries.values():
        clean_path(directory)
    for module, owner in targets(path):
        target = module.replace(".", "/") + ".olean"
        if [root for root, d in libraries.items() if (d / target).is_file()] != [owner]:
            raise ValueError(f"missing or ambiguous library module {module}")
        for suffix in ("", ".server", ".private"):
            clean_path(libraries[owner] / (target + suffix))
    return ":".join(str(p) for p in libraries.values() if p.is_dir())


if __name__ == "__main__":
    action, root = sys.argv[1:]
    destination = Path(root).absolute()
    if action == "prepare":
        prepare(destination)
    elif action != "path":
        raise SystemExit("use prepare or path")
    print(search_path(destination))
