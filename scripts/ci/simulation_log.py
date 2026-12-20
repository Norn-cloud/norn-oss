import json
import re
import sys
from pathlib import Path

RECORD = re.compile(r"(?:^|\s)(HEGEL_TRACE|HEGEL_PREFIX|VOPR_ORIGINAL|VOPR_REDUCED|MEMORY_ORIGINAL|MEMORY_REDUCED|(?:MEMORY|HEGEL|VOPR|DPOR|SQL|BYTE|HOST_MUTANT|DPOR_MUTANT|VOPR_MUTANT)_COVERAGE) (.*)$")
HOSTS = {
    "memory", "disk", "restricted-memory", "restricted-disk", "callback",
    "disk-fault", "restricted-fault", "callback-fault", "memory-fault", "network", "callback-network",
}
PROGRAMS = {"curated": 10, "four-actors": 256, "asymmetric": 1024}
BYTE_PATHS = {
    "transfer", "conflict", "lost reply", "io", "crash", "before commit", "advance", "schedule", "cancel",
    "fire", "inject", "consume", "publish", "reopen", "statement fault", "replayed after reopen",
    "timer delivered", "reordered", "stale consumption", "duplicate delivered",
}

MUTANTS = {
    "DPOR_MUTANT_COVERAGE": {
        "dropped_fact_read_footprint", "dropped_subtype_root_canonicalization",
        "dropped_outgoing_link_adjacency", "dropped_incoming_link_cardinality",
        "dropped_link_read_adjacency", "dropped_link_endpoint_fact_read", "dropped_timer_write_footprint",
        "dropped_observation_idempotency_footprint", "dropped_predicate_read_global_barrier",
        "dropped_acyclic_global_barrier",
    },
    "HOST_MUTANT_COVERAGE": {
        "commit-after-fault", "swallow-rollback", "hide-commit-failure",
        "misread-commit", "double-execution", "stale-result",
    },
    "VOPR_MUTANT_COVERAGE": {"LoseClock", "LeakRefusedWrite", "RetagStaleAck", "WriteSibling"},
}


def require_heavy(records):
    for tag, expected in MUTANTS.items():
        group = [v for k, v in records if k == tag]
        if sorted(v["mutant"] for v in group) != sorted(expected):
            raise RuntimeError(f"incomplete {tag}: {group}")
        for v in group:
            if tag == "DPOR_MUTANT_COVERAGE":
                valid = 0 < v["observed"] < v["reachable"]
            elif tag == "HOST_MUTANT_COVERAGE":
                valid = v["steps"] > 0 and v["law"]
            else:
                valid = v["seeds"] == [0, 1] and v["law"]
            if not valid:
                raise RuntimeError(f"invalid {tag}: {v}")
    domains = [v for k, v in records if k == "DPOR_COVERAGE"]
    if sorted(v["domain"] for v in domains) != sorted(PROGRAMS) or any(
        v["counts"]["programs"] != PROGRAMS[v["domain"]]
        or not 0 < v["counts"]["total_traces"] < v["counts"]["naive"]
        for v in domains
    ):
        raise RuntimeError(f"incomplete DPOR coverage: {domains}")
    cuts = [v for k, v in records if k == "SQL_COVERAGE"]
    if sorted(v["journal"] for v in cuts) != ["delete", "wal"] or any(
        not v["crash"] == v["io"] > 0 for v in cuts
    ):
        raise RuntimeError(f"incomplete statement interruption coverage: {cuts}")
    fuzz = [v for k, v in records if k == "BYTE_COVERAGE"]
    if len(fuzz) != 1:
        raise RuntimeError(f"expected one byte history report: {fuzz}")
    report = fuzz[0]["report"]
    counts = report["journals"]
    long = report["long_histories"]
    if (
        set(counts) != {"wal", "delete"} or set(long) != set(counts)
        or not sum(counts.values()) == report["histories"] >= 2000
        or any(not 64 <= long[key] <= n for key, n in counts.items())
        or not 128 <= fuzz[0]["distinctLong"] <= sum(long.values())
        or report["steps"] < report["histories"] + 63 * sum(long.values())
        or report["longest"] < 64 or report["deepest"] < 16
        or len(set(report["statements"])) < 8
        or any(report["hits"].get(path, 0) <= 0 for path in BYTE_PATHS)
    ):
        raise RuntimeError(f"incomplete byte history coverage: {fuzz}")


def require_memory(records, seed):
    reports = [v for k, v in records if k == "MEMORY_COVERAGE"]
    if len(reports) != 1:
        raise RuntimeError(f"expected a single in-memory campaign: {reports}")
    report = reports[0]
    hits = report["hits"]
    paths = {
        "send", "hold", "deliver", "retry", "committed", "debit", "credit", "pin", "pin only",
        "delayed commit", "delayed refusal", "retry committed", "retry refused", "reordered",
    }
    if any(type(hits.get(k)) is not int or hits[k] < 1000 for k in paths):
        raise RuntimeError(f"incomplete contention paths: {hits}")
    attempts = hits["send"] + hits["deliver"] + hits["retry"]
    if (
        report["campaign"] != seed or report["distinct"] != 100_000 or report["long"] != 3125
        or report["steps"] != 7_000_000 or report["sqlite"] != 64
        or not 75_000 <= report["contested"] <= report["distinct"]
        or any(hits[path] < report["contested"] for path in ("committed", "reordered", "delayed refusal", "retry committed"))
        or not 48 <= report["depth"] <= 256 or not 16 <= report["maxLag"] < 256
        or attempts < 4_000_000 or attempts + hits["hold"] != report["steps"]
        or hits["hold"] != hits["deliver"] or hits["reordered"] > hits["deliver"]
        or hits["deliver"] != hits["delayed commit"] + hits["delayed refusal"]
        or hits["retry"] != hits["retry committed"] + hits["retry refused"]
        or hits["committed"] != hits["send"] + hits["delayed commit"]
        or hits["pin only"] > hits["pin"]
        or hits["committed"] + hits["pin"] + hits["debit"] + hits["credit"] != attempts
    ):
        raise RuntimeError(f"incomplete in-memory contention campaign: {report}")


def capture(directory: Path, suite: str, seed: int) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    records = []
    failures = 0
    errors = []
    with (directory / f"{suite}.log").open("w") as log:
        log.write(f"HEGEL_SEED={seed}\n")
        for number, line in enumerate(sys.stdin, start=1):
            sys.stdout.write(line)
            log.write(line)
            match = RECORD.search(line)
            if match is None:
                continue
            tag, raw = match.groups()
            try:
                value = json.loads(raw)
            except json.JSONDecodeError as error:
                errors.append(f"{tag} line {number}: {error}")
                continue
            if not isinstance(value, dict):
                errors.append(f"{tag} line {number}: expected an object")
            elif tag.endswith("_COVERAGE"):
                records.append((tag, value))
            elif not isinstance(value.get("steps"), list) or not value["steps"]:
                errors.append(f"{tag} line {number} has no replayable steps")
            else:
                failures += 1
                path = directory / f"{suite}-{failures:03}-{tag}.json"
                path.write_text(raw + "\n")
                if tag == "HEGEL_PREFIX":
                    errors.append(f"{path} is an executed prefix that did not reproduce the reported failure")
    report = {"seed": seed, "records": records, "traces": failures, "errors": errors}
    (directory / f"{suite}.json").write_text(json.dumps(report, indent=2) + "\n")
    if errors:
        raise ValueError("\n".join(errors))
    if failures:
        raise RuntimeError(f"{failures} replay traces saved in {directory}")
    if suite == "vopr":
        lanes = [v for k, v in records if k == "VOPR_COVERAGE"]
        if sorted(v["lane"] for v in lanes) != list(range(4)) or any(
            v["campaign"] != seed or v["distinct"] != 500 or v["report"]["histories"] != 500
            or v["report"]["journals"] != {"wal": 250, "delete": 250}
            or v["report"]["long_histories"] != {"wal": 16, "delete": 16}
            or v["report"]["longest"] < 384 or v["report"]["deepest"] < 100
            for v in lanes
        ):
            raise RuntimeError("expected four VOPR lanes with 500 distinct histories each")
    elif suite == "memory":
        require_memory(records, seed)
    elif suite in ("heavy", "historical"):
        hosts = [v for k, v in records if k == "HEGEL_COVERAGE"]
        if sorted(v["host"] for v in hosts) != sorted(HOSTS) or any(
            not v["transitions"] >= v["cases"] >= 2000 or v["rejected"] != 0 or v["maxDepth"] < 16
            for v in hosts
        ):
            raise RuntimeError("missing Hegel host coverage or incomplete depth or case budget")
        if suite == "heavy":
            require_heavy(records)
    else:
        raise ValueError(f"unknown simulation suite {suite}")


if __name__ == "__main__":
    capture(Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]))
