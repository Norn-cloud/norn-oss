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
BUILD = ["cargo", "test", "--locked", "-p", ADAPTER, "--lib", "--no-run",
         "--message-format=json-render-diagnostics"]


def lock_versions(root: Path) -> dict[str, list[str]]:
    """Follow adapter edges. Other workspace crates can use unrelated Arrow pins."""
    import tomllib

    lock_path = root / "Cargo.lock"
    with lock_path.open("rb") as source:
        packages = tomllib.load(source)["package"]

    def resolve(name: str, parent: dict[str, Any] | None = None) -> dict[str, Any]:
        matches = [p for p in packages if p["name"] == name]
        if parent is not None:
            refs = [dep for dep in parent.get("dependencies", []) if dep.split()[0] == name]
            if len(refs) != 1:
                raise ValueError(f"{lock_path}: expected one {parent['name']} -> {name} edge")
            matches = [
                p for p in matches if refs[0] in (
                    name, f"{name} {p['version']}", f"{name} {p['version']} ({p.get('source')})"
                )
            ]
        if len(matches) != 1:
            raise ValueError(f"{lock_path}: missing or ambiguous {name} package")
        return matches[0]

    adapter = resolve(ADAPTER)
    engine = resolve("datafusion", adapter)
    parquet = resolve("parquet", adapter)
    arrow = resolve("arrow", engine)
    family = [engine, parquet, arrow]
    if resolve("parquet", engine) != parquet:
        raise ValueError("adapter and DataFusion resolve different Parquet packages")
    for dep in ("arrow-array", "arrow-schema"):
        selected = resolve(dep, arrow)
        if selected != resolve(dep, parquet):
            raise ValueError(f"Arrow and Parquet resolve different {dep} packages")
        if dep == "arrow-schema" and resolve(dep, engine) != selected:
            raise ValueError("DataFusion and Arrow resolve different schema packages")
        family.append(selected)
    return {p["name"]: [p["version"]] for p in family}


def build_adapter(root: Path, versions: dict[str, list[str]]) -> tuple[Path, dict[str, Any]]:
    """Bind the binary selection to a locked Cargo invocation in this checkout."""
    import tomllib

    env = {**os.environ, "RUSTUP_TOOLCHAIN": "1.100.0"}
    proc = subprocess.run(BUILD, cwd=root, env=env, text=True, stdout=subprocess.PIPE, check=False)
    if proc.returncode:
        raise RuntimeError(f"locked adapter build failed in {root} ({proc.returncode})")
    messages = [json.loads(line) for line in proc.stdout.splitlines()]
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
    packages = {}
    for artifact in artifacts:
        name = artifact["target"]["name"].replace("_", "-")
        if name not in versions or artifact["target"]["kind"] != ["lib"]:
            continue
        with Path(artifact["manifest_path"]).open("rb") as source:
            package = tomllib.load(source)["package"]
        if package["name"] == name and package["version"] in versions[name]:
            if packages.setdefault(name, artifact["package_id"]) != artifact["package_id"]:
                raise ValueError(f"{root}: ambiguous compiled dependency {name}")
    if packages.keys() != versions.keys():
        raise ValueError(f"{root}: missing compiled dependencies {sorted(versions.keys() - packages.keys())}")
    return Path(test["executable"]).resolve(strict=True), {
        "command": BUILD, "toolchain": env["RUSTUP_TOOLCHAIN"], "packages": packages,
        "profile": test["profile"], "features": sorted(test["features"]), "fresh": test["fresh"],
    }


def find_cases(binary: Path) -> list[str]:
    proc = subprocess.run(
        [str(binary), "--list"], text=True, capture_output=True, check=False, timeout=30
    )
    if proc.returncode != 0:
        raise RuntimeError(f"{binary} --list failed ({proc.returncode}): {proc.stderr.strip()}")
    matches = sorted(
        line.removesuffix(": test")
        for line in proc.stdout.splitlines()
        if line.startswith(BOUNDS_MODULE) and line.endswith(": test")
    )
    if matches != BOUNDS_TESTS:
        raise ValueError(f"{binary}: expected {BOUNDS_TESTS!r} in --list, found {matches!r}")
    return matches


def run_once(binary: Path, root: Path, timeout: float) -> dict[str, float]:
    if platform.system() != "Linux" or not hasattr(os, "pidfd_open"):
        raise RuntimeError("per-process peak RSS requires Linux pidfd_open and wait4")
    command = [str(binary), BOUNDS_MODULE, "--test-threads=1", "--format=pretty", "--color=never"]
    with tempfile.TemporaryFile() as stdout_file, tempfile.TemporaryFile() as stderr_file:
        started = time.perf_counter()
        proc = subprocess.Popen(
            command,
            cwd=root,
            stdout=stdout_file,
            stderr=stderr_file,
            env={**os.environ, "LC_ALL": "C"},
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
        transcript = (stdout_file.read() + stderr_file.read()).decode("utf-8", errors="replace")
        tests = re.findall(r"^test (.+?) \.\.\. (.+)$", transcript, re.MULTILINE)
        summary = f"test result: ok. {len(BOUNDS_TESTS)} passed; 0 failed; 0 ignored; 0 measured;"
        results = [line for line in transcript.splitlines() if line.startswith("test result:")]
        if (proc.returncode != 0 or sorted(tests) != [(case, "ok") for case in BOUNDS_TESTS]
                or len(results) != 1 or not results[0].startswith(summary)):
            raise RuntimeError(
                f"{binary} did not pass exactly {BOUNDS_TESTS!r} (exit {proc.returncode}); "
                f"output:\n{transcript[-4000:]}"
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


def adapter_inputs(root: Path) -> tuple[str, dict[str, Any]]:
    """Only engine versions may vary in a paired adapter measurement."""
    import tomllib

    adapter = root / "crates" / ADAPTER
    with (adapter / "Cargo.toml").open("rb") as source:
        manifest = tomllib.load(source)
    for name in ("datafusion", "parquet"):
        dependency = manifest["dependencies"][name]
        if not isinstance(dependency, dict) or not dependency.pop("version", None):
            raise ValueError(f"{root}: expected a direct {name} version")
    files = sorted(p for p in (adapter / "src").rglob("*") if p.is_file())
    if (adapter / "build.rs").exists():
        files.append(adapter / "build.rs")
    if not files:
        raise ValueError(f"{adapter}: no adapter sources")
    inputs = {path.relative_to(adapter).as_posix(): sha256_file(path) for path in files}
    digest = hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()
    return digest, manifest


def measure_datafusion(args: argparse.Namespace) -> dict[str, Any]:
    """Run paired measurements after checking both lockfile trees."""
    pins: dict[Path, str] = {}
    variants: dict[str, dict[str, Any]] = {}
    manifests = []
    for key in ("baseline", "candidate"):
        root = getattr(args, key + "_root").resolve(strict=True)
        source = root / "crates/norn-olap-datafusion/src/datafusion/tests_bounds.rs"
        lock = root / "Cargo.lock"
        manifest = root / "crates" / ADAPTER / "Cargo.toml"
        for path in (source, lock, manifest):
            pins[path] = sha256_file(path)
        adapter_digest, settings = adapter_inputs(root)
        manifests.append(settings)
        variants[key] = {
            "adapter_source_sha256": adapter_digest,
            "root": str(root), "adapter_manifest_sha256": pins[manifest],
            "test_source_sha256": pins[source], "cargo_lock_sha256": pins[lock],
            "versions": lock_versions(root), "runs": [],
        }

    base, candidate = variants.values()
    if base["versions"]["datafusion"] == candidate["versions"]["datafusion"]:
        raise ValueError("the two lockfiles resolve the same DataFusion version")
    if base["test_source_sha256"] != candidate["test_source_sha256"]:
        raise ValueError("paired runs require identical tests_bounds.rs source")
    if base["adapter_source_sha256"] != candidate["adapter_source_sha256"]:
        raise ValueError("paired runs require identical adapter sources")
    if manifests[0] != manifests[1]:
        raise ValueError("adapter manifests differ outside DataFusion and Parquet versions")
    for key, variant in variants.items():
        if args.build:
            binary, variant["build"] = build_adapter(Path(variant["root"]), variant["versions"])
        else:
            binary = getattr(args, key + "_binary").resolve(strict=True)
        if binary in pins:
            raise ValueError(f"{binary} reused across pins")
        pins[binary] = sha256_file(binary)
        variant.update(binary=str(binary), binary_sha256=pins[binary], tests=find_cases(binary))
    if args.build and any(base["build"][k] != candidate["build"][k] for k in ("profile", "features")):
        raise ValueError("adapter feature set or test profile differs between builds")
    if base["binary_sha256"] == candidate["binary_sha256"]:
        raise ValueError("the two binaries are byte-identical")

    for index in range(-args.warmups, args.runs):
        for variant in ((base, candidate) if index % 2 == 0 else (candidate, base)):
            sample = run_once(Path(variant["binary"]), Path(variant["root"]), args.timeout)
            if index >= 0:
                variant["runs"].append(sample)
    for path, digest in pins.items():
        if sha256_file(path) != digest:
            raise ValueError(f"{path} changed during measurement")
    for variant in variants.values():
        root = Path(variant["root"])
        if adapter_inputs(root)[0] != variant["adapter_source_sha256"]:
            raise ValueError(f"{root}: adapter sources changed during measurement")
    ratios = {}
    for metric in ("wall_sec", "peak_rss_kib", "user_cpu_sec", "system_cpu_sec"):
        for variant in variants.values():
            variant.setdefault("medians", {})[metric] = statistics.median(
                row[metric] for row in variant["runs"]
            )
        denominator = base["medians"][metric]
        ratios[metric] = candidate["medians"][metric] / denominator if denominator else None
    return {
        "schema": "norn.datafusion-paired-measurement/v3",
        "evidence": "sampled",
        "host": {"system": platform.system(), "release": platform.release(), "machine": platform.machine()},
        "warmups_per_pin": args.warmups,
        "measured_runs_per_pin": args.runs,
        "variants": variants,
        "candidate_over_baseline_median": ratios,
        "limits": [
            ("Cargo artifact selection permits cache reuse and does not attest reproducible builds."
             if args.build else "Prebuilt binaries have no checked build provenance."),
            "Wall time and Linux wait4 peak RSS cover process startup and the full bounds module together.",
            "Adapter sources and manifest settings are paired. Other workspace code and transitive dependencies may differ.",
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
