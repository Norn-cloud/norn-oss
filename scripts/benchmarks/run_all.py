#!/usr/bin/env python3
"""Run all 5 empirical proof & cross-oracle benchmark pillars and emit summary.json."""

from __future__ import annotations

import argparse
import json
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


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run the 5-pillar empirical proof and cross-oracle benchmark suite."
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
