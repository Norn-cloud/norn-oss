#!/usr/bin/env python3
"""Run all 5 empirical proof & cross-oracle benchmark pillars and emit summary.json."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import re
import select
import statistics
import subprocess
import tempfile
import sys
import time
from pathlib import Path
from typing import Any

BENCH_DIR = Path(__file__).resolve().parent
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from common import SEED, discover_tools  # noqa: E402
from p1_world_model import run_pillar_1  # noqa: E402
from p2_tpcdi_metric_oracle import run_pillar_2  # noqa: E402
from p3_noninterference import run_pillar_3  # noqa: E402
from p4_bird_questions import run_pillar_4  # noqa: E402
from p5_solver_ocr_oracle import run_pillar_5  # noqa: E402

REQUIRED_PILLARS: frozenset[int] = frozenset({1, 2, 3, 4, 5})


def verdict(
    selected: frozenset[int], results: list[dict[str, Any]], bugs: list[dict[str, Any]]
) -> dict[str, Any]:
    """A run passes only when every required pillar ran, passed outright and found no bug."""
    partial = selected != REQUIRED_PILLARS
    passed = sum(1 for r in results if r.get("passed") is True)
    complete = len(results) == len(selected) and passed == len(results)
    return {
        "required_pillars": sorted(REQUIRED_PILLARS),
        "selected_pillars": sorted(selected),
        "partial_run": partial,
        "total_pillars": len(results),
        "pillars_passed": passed,
        "all_passed": not partial and complete and len(bugs) == 0,
    }


BOUNDS_MODULE = "datafusion::tests_bounds::"
BOUNDS_TESTS = sorted(BOUNDS_MODULE + name for name in (
    "an_unreadable_field_type_refuses_before_any_batch_decodes",
    "datafusion_bounds_cases",
    "staged_parts_are_written_without_dictionaries",
    "the_field_bound_is_the_same_for_csv_and_parquet",
))
ADAPTER = "norn-olap-datafusion"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
CHECKSUM_RE = re.compile(r"^[0-9a-f]{64}$")
SIBLING_ENGINES = ("cedar-policy", "datafox", "duckdb", "hegeltest", "redb")
WORKSPACE_CONFIGS = (
    "Cargo.toml",
    ".cargo/config.toml",
    ".cargo/config",
    "rust-toolchain.toml",
    "rust-toolchain",
)
BUILD_ENV_BLOCKLIST = (
    "RUSTC",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
)
RUNTIME_ENV_SCRUB = ("RUST_LOG", "RUST_TEST_NOCAPTURE", "RUST_TEST_THREADS")
METRICS = ("wall_sec", "peak_rss_kib", "user_cpu_sec", "system_cpu_sec")
BUILD = ["cargo", "test", "--locked", "-p", ADAPTER, "--lib", "--no-run",
         "--message-format=json-render-diagnostics"]


def lock_graph(root: Path) -> dict[str, Any]:
    """Follow adapter edges, verify crates.io family closure, and isolate sibling engines."""
    import tomllib
    from collections import deque

    lock_path = root / "Cargo.lock"
    with lock_path.open("rb") as source:
        packages = tomllib.load(source)["package"]

    def resolve_dep(ref: str) -> dict[str, Any]:
        name = ref.split()[0]
        matches = [
            p for p in packages if p["name"] == name and ref in (
                name, f"{name} {p['version']}", f"{name} {p['version']} ({p.get('source')})"
            )
        ]
        if len(matches) != 1:
            raise ValueError(f"{lock_path}: missing or ambiguous dependency {ref!r}")
        return matches[0]

    def resolve(name: str, parent: dict[str, Any] | None = None) -> dict[str, Any]:
        if parent is not None:
            refs = [dep for dep in parent.get("dependencies", []) if dep.split()[0] == name]
            if len(refs) != 1:
                raise ValueError(f"{lock_path}: expected one {parent['name']} -> {name} edge")
            return resolve_dep(refs[0])
        matches = [p for p in packages if p["name"] == name]
        if len(matches) != 1:
            raise ValueError(f"{lock_path}: missing or ambiguous {name} package")
        return matches[0]

    def require_registry(pkg: dict[str, Any]) -> None:
        checksum = pkg.get("checksum")
        if pkg.get("source") != CRATES_IO or not isinstance(checksum, str) or not CHECKSUM_RE.fullmatch(checksum):
            raise ValueError(
                f"{lock_path}: {pkg['name']} {pkg['version']} must be a checksummed crates.io package"
            )

    adapter = resolve(ADAPTER)
    if "source" in adapter:
        raise ValueError(f"{lock_path}: {ADAPTER} must be a local workspace package")
    engine = resolve("datafusion", adapter)
    parquet = resolve("parquet", adapter)
    arrow = resolve("arrow", engine)
    if resolve("parquet", engine) != parquet:
        raise ValueError("adapter and DataFusion resolve different Parquet packages")
    arrow_array = resolve("arrow-array", arrow)
    if arrow_array != resolve("arrow-array", parquet):
        raise ValueError("Arrow and Parquet resolve different arrow-array packages")
    arrow_schema = resolve("arrow-schema", arrow)
    if arrow_schema != resolve("arrow-schema", parquet):
        raise ValueError("Arrow and Parquet resolve different arrow-schema packages")
    if resolve("arrow-schema", engine) != arrow_schema:
        raise ValueError("DataFusion and Arrow resolve different schema packages")

    arrow_dep_names = {dep.split()[0] for dep in arrow.get("dependencies", [])}
    for dep in parquet.get("dependencies", []):
        dname = dep.split()[0]
        if dname.startswith("arrow-") and dname in arrow_dep_names:
            pq_pkg = resolve(dname, parquet)
            if pq_pkg != resolve(dname, arrow):
                raise ValueError(f"Arrow and Parquet resolve different {dname} packages")
            require_registry(pq_pkg)

    family = [engine, parquet, arrow, arrow_array, arrow_schema]
    for pkg in family:
        require_registry(pkg)

    df_seen: set[tuple[str, str, str | None]] = set()
    df_queue = deque([engine])
    while df_queue:
        pkg = df_queue.popleft()
        key = (pkg["name"], pkg["version"], pkg.get("source"))
        if key in df_seen:
            continue
        df_seen.add(key)
        require_registry(pkg)
        if pkg["version"] != engine["version"]:
            raise ValueError(
                f"{lock_path}: {pkg['name']} {pkg['version']} disagrees with datafusion {engine['version']}"
            )
        for dep in pkg.get("dependencies", []):
            dname = dep.split()[0]
            if dname == "datafusion" or dname.startswith("datafusion-"):
                df_queue.append(resolve_dep(dep))
            elif dname == "parquet" and resolve_dep(dep) != parquet:
                raise ValueError(f"{lock_path}: {pkg['name']} resolves a different parquet package")
            elif dname == "arrow" and resolve_dep(dep) != arrow:
                raise ValueError(f"{lock_path}: {pkg['name']} resolves a different arrow package")
            elif dname == "arrow-schema" and resolve_dep(dep) != arrow_schema:
                raise ValueError(f"{lock_path}: {pkg['name']} resolves a different arrow-schema package")
            elif dname == "arrow-array" and resolve_dep(dep) != arrow_array:
                raise ValueError(f"{lock_path}: {pkg['name']} resolves a different arrow-array package")

    ws_seen: set[tuple[str, str]] = set()
    ws_queue = deque([adapter])
    workspace_crates: set[str] = set()
    sibling_engines: dict[str, set[tuple[str, str, str]]] = {}
    other_direct_deps: dict[str, set[str]] = {}
    while ws_queue:
        pkg = ws_queue.popleft()
        key = (pkg["name"], pkg["version"])
        if key in ws_seen:
            continue
        ws_seen.add(key)
        if pkg["name"] != ADAPTER:
            workspace_crates.add(pkg["name"])
        for dep in pkg.get("dependencies", []):
            child = resolve_dep(dep)
            if "source" not in child:
                ws_queue.append(child)
                continue
            cname = child["name"]
            if cname in SIBLING_ENGINES:
                sibling_engines.setdefault(cname, set()).add(
                    (child["version"], str(child.get("source", "")), str(child.get("checksum", "")))
                )
            elif cname not in ("datafusion", "parquet", "arrow") and not cname.startswith(("datafusion-", "arrow-")):
                marker = child.get("checksum") or child.get("source") or ""
                other_direct_deps.setdefault(cname, set()).add(f"{child['version']}@{marker}")

    return {
        "versions": {p["name"]: [p["version"]] for p in family},
        "checksums": {p["name"]: p["checksum"] for p in family},
        "sources": {p["name"]: p["source"] for p in family},
        "datafusion_crates": len(df_seen),
        "workspace_crates": sorted(workspace_crates),
        "sibling_engines": {
            name: [{"version": v, "source": s, "checksum": c} for v, s, c in sorted(entries)]
            for name, entries in sorted(sibling_engines.items())
        },
        "other_direct_deps": {name: sorted(entries) for name, entries in sorted(other_direct_deps.items())},
    }


def lock_versions(root: Path) -> dict[str, list[str]]:
    """Follow adapter edges. Other workspace crates can use unrelated Arrow pins."""
    return lock_graph(root)["versions"]


def build_adapter(
    root: Path,
    versions: dict[str, list[str]],
    sources: dict[str, str] | None = None,
) -> tuple[Path, dict[str, Any]]:
    """Bind the binary selection to a locked Cargo invocation in this checkout."""
    import tomllib

    overrides = sorted(
        key for key, value in os.environ.items()
        if value and (key in BUILD_ENV_BLOCKLIST or re.fullmatch(r"CARGO_TARGET_.+_RUSTFLAGS", key))
    )
    if overrides:
        raise ValueError(f"ambient build override env vars set: {', '.join(overrides)}")
    expected_sources = sources or {name: CRATES_IO for name in versions}
    env = {k: v for k, v in os.environ.items() if not k.startswith("CARGO_PROFILE_")}
    env["RUSTUP_TOOLCHAIN"] = "1.100.0"
    proc = subprocess.run(BUILD, cwd=root, env=env, text=True, stdout=subprocess.PIPE, check=False)
    if proc.returncode:
        raise RuntimeError(f"locked adapter build failed in {root} ({proc.returncode})")
    messages = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    if not messages or messages[-1] != {"reason": "build-finished", "success": True}:
        raise ValueError(f"{root}: missing successful Cargo completion")
    artifacts = [m for m in messages if m["reason"] == "compiler-artifact"]
    manifest = root / "crates" / ADAPTER / "Cargo.toml"
    tests = [
        m for m in artifacts if Path(m["manifest_path"]).resolve() == manifest
        and m["target"]["kind"] == ["lib"] and m["profile"]["test"] and m["executable"]
    ]
    if len(tests) != 1:
        raise ValueError(f"{root}: expected one adapter library test executable")
    test = tests[0]
    packages: dict[str, str] = {}
    dependency_profiles: dict[str, Any] = {}
    dependency_features: dict[str, list[str]] = {}
    for artifact in artifacts:
        name = artifact["target"]["name"].replace("_", "-")
        if name not in versions or artifact["target"]["kind"] != ["lib"] or artifact["profile"]["test"]:
            continue
        with Path(artifact["manifest_path"]).open("rb") as source:
            package = tomllib.load(source)["package"]
        if package["name"] != name:
            continue
        if package["version"] not in versions[name]:
            raise ValueError(
                f"{root}: compiled unexpected {name} {package['version']} (expected {versions[name]})"
            )
        if expected_sources[name] not in artifact["package_id"]:
            raise ValueError(
                f"{root}: compiled {name} package_id {artifact['package_id']!r} "
                f"does not match locked source {expected_sources[name]!r}"
            )
        if packages.setdefault(name, artifact["package_id"]) != artifact["package_id"]:
            raise ValueError(f"{root}: ambiguous compiled dependency {name}")
        dependency_profiles[name] = artifact["profile"]
        dependency_features[name] = sorted(artifact["features"])
    if packages.keys() != versions.keys():
        raise ValueError(f"{root}: missing compiled dependencies {sorted(versions.keys() - packages.keys())}")
    return Path(test["executable"]).resolve(strict=True), {
        "command": BUILD, "toolchain": env["RUSTUP_TOOLCHAIN"], "profile_overrides_removed": True, "packages": packages,
        "dependency_profiles": dependency_profiles, "dependency_features": dependency_features,
        "profile": test["profile"], "features": sorted(test["features"]), "fresh": test["fresh"],
    }


def find_cases(binary: Path) -> tuple[list[str], list[str]]:
    proc = subprocess.run(
        [str(binary), "--list"],
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
        check=False,
        timeout=30,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"{binary} --list failed ({proc.returncode}): {proc.stderr.strip()}")
    lines = proc.stdout.splitlines()
    all_tests = [line.removesuffix(": test") for line in lines if line.endswith(": test")]
    if len(all_tests) != len(set(all_tests)):
        raise ValueError(f"{binary}: duplicate test names in --list")
    benches = sorted(
        line.removesuffix(": benchmark")
        for line in lines
        if line.endswith(": benchmark") and BOUNDS_MODULE in line
    )
    if benches:
        raise ValueError(f"{binary}: unexpected benchmarks matching {BOUNDS_MODULE!r}: {benches!r}")
    matches = sorted(name for name in all_tests if BOUNDS_MODULE in name)
    if matches != BOUNDS_TESTS:
        raise ValueError(f"{binary}: expected {BOUNDS_TESTS!r} in --list, found {matches!r}")
    return matches, sorted(all_tests)


def run_once(binary: Path, root: Path, timeout: float, total_tests: int) -> dict[str, float]:
    if platform.system() != "Linux" or not hasattr(os, "pidfd_open"):
        raise RuntimeError("per-process peak RSS requires Linux pidfd_open and wait4")
    command = [str(binary), BOUNDS_MODULE, "--test-threads=1", "--format=pretty", "--color=never"]
    expected_filtered = total_tests - len(BOUNDS_TESTS)
    summary_re = re.compile(
        rf"^test result: ok\. {len(BOUNDS_TESTS)} passed; 0 failed; 0 ignored; 0 measured; "
        rf"(\d+) filtered out; finished in [0-9]+(?:\.[0-9]+)?s$"
    )
    with (
        tempfile.TemporaryDirectory(prefix="norn-df-pair-") as tmpdir,
        tempfile.TemporaryFile() as stdout_file,
        tempfile.TemporaryFile() as stderr_file,
    ):
        run_env = {
            key: value for key, value in os.environ.items()
            if key not in RUNTIME_ENV_SCRUB and not key.startswith("DATAFUSION_")
        }
        run_env.update(LC_ALL="C", RUST_BACKTRACE="0", TMPDIR=tmpdir)
        started = time.perf_counter()
        proc = subprocess.Popen(
            command,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=stdout_file,
            stderr=stderr_file,
            env=run_env,
        )
        try:
            fd = os.pidfd_open(proc.pid)
            try:
                if not select.select([fd], [], [], timeout)[0]:
                    raise RuntimeError(f"{binary} timed out after {timeout:g}s")
            finally:
                os.close(fd)
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
        finally:
            if proc.returncode is None:
                proc.kill()
                proc.wait()
        elapsed = time.perf_counter() - started
        stdout_file.seek(0)
        stderr_file.seek(0)
        stdout_text = stdout_file.read().decode("utf-8", errors="replace")
        stderr_text = stderr_file.read().decode("utf-8", errors="replace")
        stdout_lines = stdout_text.splitlines()
        running_lines = [line for line in stdout_lines if re.fullmatch(r"running \d+ tests?", line)]
        tests = re.findall(r"^test (.+?) \.\.\. (.+)$", stdout_text, re.MULTILINE)
        results = [line for line in stdout_lines if line.startswith("test result:")]
        summary_match = summary_re.fullmatch(results[0]) if len(results) == 1 else None
        if (
            proc.returncode != 0
            or running_lines != [f"running {len(BOUNDS_TESTS)} tests"]
            or sorted(tests) != [(case, "ok") for case in BOUNDS_TESTS]
            or summary_match is None
            or int(summary_match.group(1)) != expected_filtered
        ):
            raise RuntimeError(
                f"{binary} did not pass exactly {BOUNDS_TESTS!r} with {expected_filtered} filtered out "
                f"(exit {proc.returncode}); stdout:\n{stdout_text[-2000:]}\nstderr:\n{stderr_text[-2000:]}"
            )
        return {
            "wall_sec": elapsed,
            "peak_rss_kib": float(usage.ru_maxrss),
            "user_cpu_sec": float(usage.ru_utime),
            "system_cpu_sec": float(usage.ru_stime),
        }


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def adapter_inputs(root: Path) -> tuple[str, dict[str, Any], dict[str, str]]:
    """Only engine versions may vary in a paired adapter measurement."""
    import tomllib

    adapter = root / "crates" / ADAPTER
    with (adapter / "Cargo.toml").open("rb") as source:
        manifest = tomllib.load(source)
    reqs: dict[str, str] = {}
    for name in ("datafusion", "parquet"):
        dependency = manifest["dependencies"][name]
        version = dependency.pop("version", None) if isinstance(dependency, dict) else None
        if not isinstance(version, str) or not re.fullmatch(r"=[0-9]+[.][0-9]+[.][0-9]+", version.strip()):
            raise ValueError(f"{root}: expected an exact direct {name} pin (=X.Y.Z)")
        reqs[name] = version.strip()
    files = sorted(p for p in (adapter / "src").rglob("*") if p.is_file())
    if (adapter / "build.rs").exists():
        files.append(adapter / "build.rs")
    if not files:
        raise ValueError(f"{adapter}: no adapter sources")
    inputs = {path.relative_to(adapter).as_posix(): sha256_file(path) for path in files}
    digest = hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()
    return digest, manifest, reqs


def workspace_inputs(root: Path, workspace_crates: list[str]) -> str:
    """Hash workspace build config and reachable workspace dependency crates."""
    import tomllib

    root_manifest = root / "Cargo.toml"
    with root_manifest.open("rb") as source:
        root_toml = tomllib.load(source)
    inputs: dict[str, str] = {}
    for rel in WORKSPACE_CONFIGS:
        path = root / rel
        if path.exists():
            inputs[rel] = sha256_file(path)
    member_map: dict[str, Path] = {}
    for member in root_toml.get("workspace", {}).get("members", []):
        member_path = root / member
        with (member_path / "Cargo.toml").open("rb") as source:
            member_name = tomllib.load(source)["package"]["name"]
        member_map[member_name] = member_path
    for crate in sorted(workspace_crates):
        if crate not in member_map:
            raise ValueError(f"{root}: local dependency {crate} is not a workspace member")
        crate_dir = member_map[crate]
        files = [crate_dir / "Cargo.toml"]
        if crate == "norn-expr":
            files.extend(crate_dir / "data" / "tzdb" / f"{release}.tzdb" for release in ("2025b", "2026c"))
        if (crate_dir / "build.rs").exists():
            files.append(crate_dir / "build.rs")
        if (crate_dir / "src").is_dir():
            files.extend(p for p in (crate_dir / "src").rglob("*") if p.is_file())
        for path in sorted(files):
            inputs[path.relative_to(root).as_posix()] = sha256_file(path)
    return hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()


def measure_datafusion(args: argparse.Namespace) -> dict[str, Any]:
    """Run paired measurements after checking both lockfile trees."""
    if args.out is not None:
        if args.out.exists():
            raise FileExistsError(f"output path already exists: {args.out}")
        if not args.out.parent.is_dir():
            raise FileNotFoundError(f"output directory does not exist: {args.out.parent}")
    pins: dict[Path, str] = {}
    variants: dict[str, dict[str, Any]] = {}
    graphs: dict[str, dict[str, Any]] = {}
    manifests = []
    listed_suites: dict[str, list[str]] = {}
    for key in ("baseline", "candidate"):
        root = getattr(args, key + "_root").resolve(strict=True)
        source = root / "crates/norn-olap-datafusion/src/datafusion/tests_bounds.rs"
        lock = root / "Cargo.lock"
        manifest = root / "crates" / ADAPTER / "Cargo.toml"
        for path in (source, lock, manifest):
            pins[path] = sha256_file(path)
        graph = lock_graph(root)
        adapter_digest, settings, reqs = adapter_inputs(root)
        for name, req in reqs.items():
            if req.removeprefix("=") != graph["versions"][name][0]:
                raise ValueError(
                    f"{root}: manifest pin {name} {req!r} disagrees with Cargo.lock {graph['versions'][name][0]!r}"
                )
        major = {"baseline": "55", "candidate": "56"}[key]
        if graph["versions"]["datafusion"][0].split(".")[0] != major:
            raise ValueError(f"{key} must use DataFusion {major}.x")
        ws_digest = workspace_inputs(root, graph["workspace_crates"])
        graphs[key] = graph
        manifests.append(settings)
        variants[key] = {
            "adapter_source_sha256": adapter_digest,
            "workspace_inputs_sha256": ws_digest,
            "workspace_crates": graph["workspace_crates"],
            "root": str(root), "adapter_manifest_sha256": pins[manifest],
            "test_source_sha256": pins[source], "cargo_lock_sha256": pins[lock],
            "versions": graph["versions"],
            "family_checksums": graph["checksums"],
            "datafusion_crates": graph["datafusion_crates"],
            "sibling_engines": graph["sibling_engines"],
            "runs": [],
        }

    base, candidate = variants.values()
    if base["root"] == candidate["root"]:
        raise ValueError("baseline and candidate roots must be distinct")
    if base["test_source_sha256"] != candidate["test_source_sha256"]:
        raise ValueError("paired runs require identical tests_bounds.rs source")
    if base["adapter_source_sha256"] != candidate["adapter_source_sha256"]:
        raise ValueError("paired runs require identical adapter sources")
    if manifests[0] != manifests[1]:
        raise ValueError("adapter manifests differ outside DataFusion and Parquet versions")
    if base["workspace_inputs_sha256"] != candidate["workspace_inputs_sha256"]:
        raise ValueError("workspace build config or reachable workspace crates differ between roots")
    if base["sibling_engines"] != candidate["sibling_engines"]:
        raise ValueError("sibling engine pins differ between roots; qualify engines independently")
    for key, variant in variants.items():
        if args.build:
            binary, variant["build"] = build_adapter(
                Path(variant["root"]), variant["versions"], graphs[key]["sources"]
            )
        else:
            binary = getattr(args, key + "_binary").resolve(strict=True)
        if binary in pins:
            raise ValueError(f"{binary} reused across pins")
        pins[binary] = sha256_file(binary)
        bounds_tests, all_tests = find_cases(binary)
        listed_suites[key] = all_tests
        variant.update(
            binary=str(binary),
            binary_sha256=pins[binary],
            tests=bounds_tests,
            listed_test_count=len(all_tests),
        )
    if listed_suites["baseline"] != listed_suites["candidate"]:
        raise ValueError("paired binaries list different library test inventories")
    feature_changes = None
    if args.build:
        left, right = (v["build"]["dependency_features"] for v in (base, candidate))
        feature_changes = {
            name: {"baseline": left.get(name), "candidate": right.get(name)}
            for name in sorted(left.keys() | right.keys()) if left.get(name) != right.get(name)
        }
        for field in ("profile", "features", "dependency_profiles"):
            if base["build"][field] != candidate["build"][field]:
                raise ValueError(f"adapter build {field} differs between pins")
    if base["binary_sha256"] == candidate["binary_sha256"]:
        raise ValueError("the two binaries are byte-identical")

    for index in range(-args.warmups, args.runs):
        pair = (base, candidate) if index % 2 == 0 else (candidate, base)
        for position, variant in enumerate(pair):
            sample = run_once(
                Path(variant["binary"]),
                Path(variant["root"]),
                args.timeout,
                variant["listed_test_count"],
            )
            if index >= 0:
                variant["runs"].append({
                    **sample,
                    "round": index,
                    "order": "first" if position == 0 else "second",
                })
    for path, digest in pins.items():
        if sha256_file(path) != digest:
            raise ValueError(f"{path} changed during measurement")
    for variant in variants.values():
        root = Path(variant["root"])
        if adapter_inputs(root)[0] != variant["adapter_source_sha256"]:
            raise ValueError(f"{root}: adapter sources changed during measurement")
        if workspace_inputs(root, variant["workspace_crates"]) != variant["workspace_inputs_sha256"]:
            raise ValueError(f"{root}: workspace build config or dependency crates changed during measurement")

    base_other = graphs["baseline"]["other_direct_deps"]
    cand_other = graphs["candidate"]["other_direct_deps"]
    non_family_changes = {
        name: {"baseline": base_other.get(name, []), "candidate": cand_other.get(name, [])}
        for name in sorted(base_other.keys() | cand_other.keys())
        if base_other.get(name, []) != cand_other.get(name, [])
    }

    ratios: dict[str, float | None] = {}
    paired_ratios: dict[str, dict[str, float] | None] = {}
    for metric in METRICS:
        for variant in variants.values():
            values = [row[metric] for row in variant["runs"]]
            med = statistics.median(values)
            variant.setdefault("medians", {})[metric] = med
            variant.setdefault("spread", {})[metric] = {
                "min": min(values), "median": med, "max": max(values),
            }
        denominator = base["medians"][metric]
        ratios[metric] = candidate["medians"][metric] / denominator if denominator else None
        round_ratios = [
            candidate["runs"][i][metric] / base["runs"][i][metric]
            for i in range(args.runs)
            if base["runs"][i][metric]
        ]
        paired_ratios[metric] = (
            {
                "min": min(round_ratios),
                "median": statistics.median(round_ratios),
                "max": max(round_ratios),
            }
            if len(round_ratios) == args.runs else None
        )
    return {
        "schema": "norn.datafusion-paired-measurement/v3",
        "evidence": "sampled",
        "host": {"system": platform.system(), "release": platform.release(), "machine": platform.machine()},
        "warmups_per_pin": args.warmups,
        "measured_runs_per_pin": args.runs,
        "variants": variants,
        "non_family_dependency_changes": non_family_changes,
        "dependency_feature_changes": feature_changes,
        "datafusion_majors": {"baseline": 55, "candidate": 56},
        "candidate_over_baseline_median": ratios,
        "paired_round_ratios": paired_ratios,
        "limits": [
            ("Cargo artifact selection permits cache reuse and does not attest reproducible builds."
             if args.build else "Prebuilt binaries have no checked build provenance."),
            "Wall time and Linux wait4 peak RSS cover process startup and the full bounds module together.",
            "Adapter sources, workspace build config, reachable workspace crates and sibling engines are paired; other third-party transitive dependencies may still differ.",
            "Dependency feature differences can affect timings. Prebuilt feature parity is unknown.",
            "Host contention, clock speed and thermal state are uncontrolled.",
        ],
    }


def datafusion_pair(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        prog="run_all.py datafusion-pair",
        description="Compare two locked DataFusion adapters on Linux with Python 3.11+.",
        epilog="Use --build to select locked Cargo artifacts, or provide both prebuilt binaries without provenance.",
    )
    parser.add_argument("--build", action="store_true", help="Build both locked trees and select Cargo test artifacts")
    for name in ("baseline", "candidate"):
        parser.add_argument(f"--{name}-root", type=Path, required=True)
        parser.add_argument(f"--{name}-binary", type=Path)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args(argv)
    if args.build and (args.baseline_binary or args.candidate_binary):
        parser.error("--build cannot use externally selected binaries")
    if not args.build and not (args.baseline_binary and args.candidate_binary):
        parser.error("supply --build or both prebuilt binaries")
    if args.warmups < 1 or args.runs < 3 or not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("require at least one warmup, three measured runs, and a positive timeout")
    try:
        encoded = json.dumps(measure_datafusion(args), indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as output:
                output.write(encoded + "\n")
    except (KeyError, OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        parser.exit(2, f"measurement refused: {error}\n")
    print(encoded)
    return 0


def main() -> int:
    if sys.argv[1:2] == ["datafusion-pair"]:
        return datafusion_pair(sys.argv[2:])
    parser = argparse.ArgumentParser(
        description="Run the 5-pillar empirical proof and cross-oracle benchmark suite.",
        epilog="For the independent adapter comparison use run_all.py datafusion-pair --help.",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help="Optional path to write the JSON summary report (in addition to stdout).",
    )
    parser.add_argument(
        "--pillars",
        type=str,
        default="1,2,3,4,5",
        help="Comma-separated list of pillar numbers to run (default: 1,2,3,4,5).",
    )
    args = parser.parse_args()

    selected = frozenset(int(tok.strip()) for tok in args.pillars.split(",") if tok.strip())
    unknown = sorted(selected - REQUIRED_PILLARS)
    if unknown or not selected:
        parser.error(f"--pillars must name pillars from {sorted(REQUIRED_PILLARS)}, got {unknown}")
    tools = discover_tools()

    runners = [
        (1, run_pillar_1),
        (2, run_pillar_2),
        (3, run_pillar_3),
        (4, run_pillar_4),
        (5, run_pillar_5),
    ]

    suite_start = time.monotonic()
    results: list[dict[str, Any]] = []
    all_bugs: list[dict[str, Any]] = []

    for num, fn in runners:
        if num not in selected:
            continue
        t0 = time.monotonic()
        res = fn(tools)
        res["duration_sec"] = round(time.monotonic() - t0, 3)
        results.append(res)
        all_bugs.extend(res.get("bugs", []))

    summary = {
        "schema": "norn.empirical-benchmark-summary/v1",
        "seed": SEED,
        **verdict(selected, results, all_bugs),
        "total_duration_sec": round(time.monotonic() - suite_start, 3),
        "bugs_discovered": all_bugs,
        "pillars": results,
    }

    encoded = json.dumps(summary, indent=2, sort_keys=True)
    if args.out is not None:
        args.out.write_text(encoded + "\n", encoding="utf-8")
    print(encoded)
    return 0 if summary["all_passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
