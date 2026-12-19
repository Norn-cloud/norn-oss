import argparse
import asyncio
import json
import signal
import subprocess
import tempfile
from pathlib import Path

WORKER = "suites::recovery::process_death::sqlite_process_death_worker"
PREFIX = "NORN_CRASH "


def worker_command(scope: list[str]) -> list[str]:
    build = subprocess.run(
        ["cargo", "test", "--locked", *scope, "--lib", "--no-run",
         "--message-format=json-render-diagnostics"],
        check=True, stdout=subprocess.PIPE, text=True, timeout=1200,
    )
    binaries = [
        item["executable"] for item in map(json.loads, build.stdout.splitlines())
        if item["reason"] == "compiler-artifact" and item["profile"]["test"]
        and item["target"]["name"] == "norn_cell" and item.get("executable")
    ]
    if len(binaries) != 1:
        raise RuntimeError(f"expected exactly one norn-cell test binary, found {binaries}")
    cmd = [binaries[0], WORKER, "--ignored", "--exact"]
    listing = subprocess.check_output([*cmd, "--list"], text=True, timeout=30)
    if [line for line in listing.splitlines() if line.endswith(": test")] != [f"{WORKER}: test"]:
        raise RuntimeError(f"missing or ambiguous crash worker: {listing}")
    return [*cmd, "--nocapture", "--test-threads=1"]


def run(cmd: list[str], request: str, directory: str | None = None) -> str:
    result = subprocess.run(
        cmd, cwd=directory, input=request + "\n", text=True, stdout=subprocess.PIPE, timeout=60,
    )
    replies = [line.removeprefix(PREFIX) for line in result.stdout.splitlines() if line.startswith(PREFIX)]
    if result.returncode or len(replies) != 1:
        raise RuntimeError(f"worker failed for {request}: {result.stdout}")
    return replies[0]


async def stop(cmd: list[str], case: str, directory: str) -> None:
    proc = await asyncio.create_subprocess_exec(
        *cmd, cwd=directory, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
    )
    try:
        proc.stdin.write(f"stop {case}\n".encode())
        await proc.stdin.drain()
        expected = f"{PREFIX}ready {proc.pid} {case}\n".encode()
        async for line in proc.stdout:
            if line == expected:
                proc.kill()
                if await proc.wait() != -signal.SIGKILL:
                    raise RuntimeError(f"worker was not killed at {case}")
                return
        raise RuntimeError(f"worker never reached {case}")
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()


async def main() -> None:
    parser = argparse.ArgumentParser(allow_abbrev=False)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--workspace", action="store_true")
    parser.add_argument("--exclude", action="append", default=[])
    args = parser.parse_args()
    if args.exclude and (not args.workspace or "norn-cell" in args.exclude):
        parser.error("workspace scope must include norn-cell")
    scope = ["--workspace"] if args.workspace else ["-p", "norn-cell"]
    for package in args.exclude:
        scope.extend(["--exclude", package])
    cmd = worker_command(scope)
    points = run(cmd, "points").split()
    required = {"Begun", "FactsApplied", "LinksApplied", "EventsAppended",
                "EffectsEnqueued", "ReceiptWritten", "Committed"}
    if not required <= set(points) or len(points) != len(set(points)):
        raise RuntimeError(f"invalid CommitPoint matrix: {points}")
    selected = ["ReceiptWritten", "Committed"] if args.smoke else points
    cases = [f"{journal} {point}" for journal in ("wal", "delete") for point in selected]
    for case in cases:
        with tempfile.TemporaryDirectory() as directory:
            print(f"Killing at {case}", flush=True)
            await asyncio.wait_for(stop(cmd, case, directory), timeout=60)
            if run(cmd, f"verify {case}", directory) != f"verified {case}":
                raise RuntimeError(f"missing recovery confirmation for {case}")
            first = "replayed" if case.endswith(" Committed") else "committed"
            print(f"Recovered {case}, first retry {first}, second replayed, follow-up passed", flush=True)
    print(f"Recovered and retried {len(cases)} killed transactions")


if __name__ == "__main__":
    asyncio.run(main())
