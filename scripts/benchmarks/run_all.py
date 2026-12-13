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


TEST_NAME = "datafusion::tests_bounds::datafusion_bounds_cases"
PACKAGES = ("datafusion", "parquet", "arrow-array", "arrow-schema")


def lock_versions(root: Path) -> dict[str, list[str]]:
    import tomllib

    lock_path = root / "Cargo.lock"
    with lock_path.open("rb") as source:
        lock = tomllib.load(source)
    versions: dict[str, list[str]] = {}
    for name in PACKAGES:
        found = sorted({
            package["version"]
            for package in lock.get("package", [])
            if package.get("name") == name
        })
        if not found or (name == "datafusion" and len(found) != 1):
            raise ValueError(f"{lock_path}: expected locked {name}, found {found}")
        versions[name] = found
    return versions


def find_case(binary: Path) -> str:
    proc = subprocess.run(
        [str(binary), "--list"], text=True, capture_output=True, check=False, timeout=30
    )
    if proc.returncode != 0:
        raise RuntimeError(f"{binary} --list failed ({proc.returncode}): {proc.stderr.strip()}")
    matches = [
        line.removesuffix(": test")
        for line in proc.stdout.splitlines()
        if line.endswith(": test") and line.removesuffix(": test") == TEST_NAME
    ]
    if len(matches) != 1:
        raise ValueError(
            f"{binary}: expected exactly one {TEST_NAME} test in --list, found {matches}"
        )
    return matches[0]


def run_once(binary: Path, test: str, root: Path, timeout: float) -> dict[str, float]:
    if platform.system() != "Linux" or not hasattr(os, "pidfd_open"):
        raise RuntimeError("per-process peak RSS requires Linux pidfd_open and wait4")
    command = [str(binary), test, "--exact", "--test-threads=1"]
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
        passed_line = re.compile(rf"test\s+{re.escape(test)}\s+\.\.\.\s+ok")
        if proc.returncode != 0 or not passed_line.search(transcript):
            raise RuntimeError(
                f"{binary} did not pass exactly {test!r} (exit {proc.returncode}); "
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


def measure_datafusion(args: argparse.Namespace) -> dict[str, Any]:
    """Run prebuilt test binaries for two separately built lockfile trees."""
    pins: dict[Path, str] = {}
    variants: dict[str, dict[str, Any]] = {}
    for key in ("baseline", "candidate"):
        root = getattr(args, key + "_root").resolve(strict=True)
        binary = getattr(args, key + "_binary").resolve(strict=True)
        source = root / "crates/norn-olap-datafusion/src/datafusion/tests_bounds.rs"
        lock = root / "Cargo.lock"
        for path in (source, lock, binary):
            pins[path] = sha256_file(path)
        variants[key] = {
            "root": str(root), "binary": str(binary), "binary_sha256": pins[binary],
            "test_source_sha256": pins[source], "cargo_lock_sha256": pins[lock],
            "versions": lock_versions(root), "test": find_case(binary), "runs": [],
        }

    base, candidate = variants.values()
    if base["versions"]["datafusion"] == candidate["versions"]["datafusion"]:
        raise ValueError("the two lockfiles resolve the same DataFusion version")
    if base["test_source_sha256"] != candidate["test_source_sha256"]:
        raise ValueError("paired runs require identical tests_bounds.rs source")
    if base["binary_sha256"] == candidate["binary_sha256"]:
        raise ValueError("the two binaries are byte-identical")

    for index in range(-args.warmups, args.runs):
        for variant in ((base, candidate) if index % 2 == 0 else (candidate, base)):
            sample = run_once(Path(variant["binary"]), TEST_NAME, Path(variant["root"]), args.timeout)
            if index >= 0:
                variant["runs"].append(sample)
    for path, digest in pins.items():
        if sha256_file(path) != digest:
            raise ValueError(f"{path} changed during measurement")
    ratios = {}
    for metric in ("wall_sec", "peak_rss_kib", "user_cpu_sec", "system_cpu_sec"):
        for variant in variants.values():
            variant.setdefault("medians", {})[metric] = statistics.median(
                row[metric] for row in variant["runs"]
            )
        denominator = base["medians"][metric]
        ratios[metric] = candidate["medians"][metric] / denominator if denominator else None
    return {
        "schema": "norn.datafusion-paired-measurement/v1",
        "evidence": "sampled",
        "host": {"system": platform.system(), "release": platform.release(), "machine": platform.machine()},
        "warmups_per_pin": args.warmups,
        "measured_runs_per_pin": args.runs,
        "variants": variants,
        "candidate_over_baseline_median": ratios,
        "limits": [
            "The binary hashes do not establish that each binary was rebuilt from its lockfile.",
            "Wall time and Linux wait4 peak RSS cover process startup and all six controls together.",
            "Host contention, clock speed and thermal state are uncontrolled.",
        ],
    }


def datafusion_pair(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        prog="run_all.py datafusion-pair",
        description="Compare two prebuilt norn-olap-datafusion lib test binaries on Linux with Python 3.11+.",
        epilog="Build each pin separately with cargo test --locked -p norn-olap-datafusion --lib --no-run.",
    )
    for name in ("baseline", "candidate"):
        parser.add_argument(f"--{name}-root", type=Path, required=True)
        parser.add_argument(f"--{name}-binary", type=Path, required=True)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args(argv)
    if args.warmups < 1 or args.runs < 3 or not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("require at least one warmup, three measured runs, and a positive timeout")
    try:
        encoded = json.dumps(measure_datafusion(args), indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as output:
                output.write(encoded + "\n")
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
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
