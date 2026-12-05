#!/usr/bin/env python3
"""Build the runnable status matrix once and verify each named test."""

import json
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
STATUS = ROOT / "docs/authoring/runnable/status.md"
COMMAND = re.compile(
    r"cargo test --locked -p ([a-z0-9-]+) (?:--lib|--test ([a-z0-9_]+)) ([a-z_:]+) -- --exact"
)
ONE_PASS = re.compile(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", re.MULTILINE)
TIMEOUT = 600


def run_test(pkg: str, cwd: Path, binary: str, test: str) -> None:
    run = subprocess.run([binary, test, "--exact"], cwd=cwd, check=False,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=TIMEOUT)
    if run.returncode or not ONE_PASS.search(run.stdout):
        raise SystemExit(f"{pkg} {test}: expected one passing test\n{run.stdout}")


def build_and_run(rows: list[tuple[str, str | None, str]], pool: ThreadPoolExecutor) -> None:
    runs = []
    for pkg in dict.fromkeys(pkg for pkg, _, _ in rows):
        manifest = ROOT / "crates" / pkg / "Cargo.toml"
        tests = [(target, test) for owner, target, test in rows if owner == pkg]
        # A separate build per package preserves the documented feature resolution.
        args = ["cargo", "test", "--locked", "--no-run", "--message-format=json", "-p", pkg]
        for target in dict.fromkeys(target for target, _ in tests):
            args.extend(("--test", target) if target else ("--lib",))
        build = subprocess.run(args, cwd=ROOT, check=False, stdout=subprocess.PIPE, text=True, timeout=TIMEOUT)
        if build.returncode:
            raise SystemExit(build.stdout)

        executables: dict[str | None, list[str]] = {}
        for line in build.stdout.splitlines():
            event = json.loads(line)
            if (event["reason"] != "compiler-artifact" or not event["profile"]["test"]
                    or not event["executable"] or Path(event["manifest_path"]).resolve() != manifest):
                continue
            kind = event["target"]["kind"]
            if "lib" in kind or "test" in kind:
                target = event["target"]["name"] if "test" in kind else None
                executables.setdefault(target, []).append(event["executable"])

        for target, test in tests:
            binary = executables.get(target, [])
            if len(binary) != 1:
                raise SystemExit(f"{pkg} {target or '--lib'}: expected one test executable, found {len(binary)}")
            runs.append(pool.submit(run_test, pkg, manifest.parent, binary[0], test))
    for run in runs:
        run.result()


def main() -> None:
    rows = []
    for command in re.findall(r"`(cargo\s+test\b[^`]+)`", STATUS.read_text(encoding="utf-8")):
        match = COMMAND.fullmatch(command)
        if match is None:
            raise SystemExit(f"{STATUS}: unsupported command {command!r}")
        pkg, target, test = match.groups()
        rows.append((pkg, target, test))
    if len(rows) != 8 or len(set(rows)) != len(rows):
        raise SystemExit(f"{STATUS}: expected eight distinct release tests, found {len(set(rows))}")

    # Keep one Cargo build at a time. Completed test binaries can run while the
    # next package builds, without contending for Cargo's build lock.
    with ThreadPoolExecutor(max_workers=4) as pool:
        build_and_run(rows, pool)


if __name__ == "__main__":
    main()
