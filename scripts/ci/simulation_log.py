import json
import re
import sys
from pathlib import Path

RECORD = re.compile(r"(?:^|\s)(HEGEL_TRACE|VOPR_ORIGINAL|VOPR_REDUCED|(?:HEGEL|VOPR|DPOR)_COVERAGE) (\{.*\})\s*$")


def capture(directory: Path, suite: str, seed: int) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    records = []
    failures = 0
    with (directory / f"{suite}.log").open("w") as log:
        log.write(f"HEGEL_SEED={seed}\n")
        for line in sys.stdin:
            sys.stdout.write(line)
            log.write(line)
            match = RECORD.search(line)
            if match is None:
                continue
            tag, raw = match.groups()
            value = json.loads(raw)
            if tag.endswith("_COVERAGE"):
                records.append((tag, value))
            else:
                failures += 1
                path = directory / f"{suite}-{failures:03}-{tag}.json"
                path.write_text(raw + "\n")
                if not value.get("steps"):
                    raise ValueError(f"{path} has no replayable steps")
    report = {"seed": seed, "records": records, "traces": failures}
    (directory / f"{suite}.json").write_text(json.dumps(report, indent=2) + "\n")
    if failures:
        raise RuntimeError(f"{failures} replay traces saved in {directory}")
    if suite == "vopr":
        lanes = [v for k, v in records if k == "VOPR_COVERAGE"]
        if sorted(v["lane"] for v in lanes) != list(range(4)) or any(
            v["campaign"] != seed or v["distinct"] != 500 or v["report"]["histories"] != 500
            for v in lanes
        ):
            raise RuntimeError("expected four VOPR lanes with 500 distinct histories each")
    elif suite in ("heavy", "historical"):
        hosts = [v for k, v in records if k == "HEGEL_COVERAGE"]
        if len({v["host"] for v in hosts}) < 11 or any(v["cases"] < 2000 for v in hosts):
            raise RuntimeError("missing Hegel host coverage or incomplete case budget")
        if suite == "heavy":
            domains = {v["domain"] for k, v in records if k == "DPOR_COVERAGE"}
            if not {"curated", "four-actors", "asymmetric"} <= domains:
                raise RuntimeError(f"missing DPOR coverage: {domains}")
    else:
        raise ValueError(f"unknown simulation suite {suite}")


if __name__ == "__main__":
    capture(Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]))
