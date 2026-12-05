"""Shared helpers for the 5-pillar empirical proof and cross-oracle benchmark suite."""

from __future__ import annotations

import hashlib
import http.client
import json
import os
import random
import shutil
import socket
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

SEED = 20261205
REPO_ROOT = Path(__file__).resolve().parents[2]


@dataclass(frozen=True)
class ToolPaths:
    """Resolved native binaries used by the benchmark suite."""

    norn_cli: Path
    solver_oracle_cli: Path
    question_oracle_cli: Path


def _find_binary(env_var: str, candidates: list[Path], fallback_cmd: str | None = None) -> Path:
    override = os.environ.get(env_var)
    if override:
        path = Path(override).resolve()
        if path.is_file():
            return path
        raise FileNotFoundError(f"{env_var}={override} does not exist")
    for candidate in candidates:
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    if fallback_cmd:
        which = shutil.which(fallback_cmd)
        if which:
            return Path(which)
    checked = ", ".join(str(p) for p in candidates)
    raise FileNotFoundError(
        f"Binary for {env_var} not found. Checked: {checked}. "
        f"Build with `cargo build --release -p norn-cli` and "
        f"`cargo build --release -p norn-projections --example solver_oracle_cli` and "
        f"`cargo build --release -p norn-cell --example question_oracle_cli`."
    )


def discover_tools(repo_root: Path = REPO_ROOT) -> ToolPaths:
    """Locate compiled norn CLI and example oracle harnesses."""
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", str(repo_root / "target")))
    norn_cli = _find_binary(
        "NORN_BIN",
        [
            target_dir / "release" / "norn",
            target_dir / "debug" / "norn",
        ],
        fallback_cmd="norn",
    )
    solver_cli = _find_binary(
        "NORN_SOLVER_ORACLE_BIN",
        [
            target_dir / "release" / "examples" / "solver_oracle_cli",
            target_dir / "debug" / "examples" / "solver_oracle_cli",
        ],
    )
    question_cli = _find_binary(
        "NORN_QUESTION_ORACLE_BIN",
        [
            target_dir / "release" / "examples" / "question_oracle_cli",
            target_dir / "debug" / "examples" / "question_oracle_cli",
        ],
    )
    return ToolPaths(
        norn_cli=norn_cli,
        solver_oracle_cli=solver_cli,
        question_oracle_cli=question_cli,
    )


def seeded_rng(salt: int = 0) -> random.Random:
    """Return a deterministic PRNG seeded from the fixed benchmark seed."""
    return random.Random(SEED + salt)


def sha256_hex(data: bytes) -> str:
    """Return lowercase hexadecimal SHA-256 digest of bytes."""
    return hashlib.sha256(data).hexdigest()


def run_cmd(
    args: list[str],
    *,
    cwd: Path | None = None,
    stdin_text: str | None = None,
    env: dict[str, str] | None = None,
    timeout: float = 120.0,
) -> subprocess.CompletedProcess[str]:
    """Execute a subprocess deterministically without shell interpolation."""
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    return subprocess.run(
        args,
        cwd=str(cwd) if cwd else None,
        input=stdin_text,
        text=True,
        capture_output=True,
        env=merged_env,
        timeout=timeout,
        check=False,
    )


def run_json_oracle(binary: Path, payload: dict[str, Any], timeout: float = 120.0) -> dict[str, Any]:
    """Invoke a JSON stdin -> JSON stdout oracle binary."""
    proc = run_cmd([str(binary)], stdin_text=json.dumps(payload), timeout=timeout)
    if proc.returncode != 0:
        raise RuntimeError(
            f"{binary.name} exited with {proc.returncode}: stderr={proc.stderr.strip()} stdout={proc.stdout.strip()}"
        )
    return json.loads(proc.stdout)


def pick_free_loopback_port() -> int:
    """Reserve and return an available ephemeral loopback TCP port."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def http_request(
    host: str,
    port: int,
    method: str,
    path: str,
    *,
    headers: dict[str, str] | None = None,
    body: bytes | str | None = None,
    timeout: float = 10.0,
) -> tuple[int, bytes]:
    """Perform a raw HTTP/1.1 request and return (status_code, exact_body_bytes)."""
    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    try:
        req_headers = dict(headers or {})
        payload: bytes | None
        if isinstance(body, str):
            payload = body.encode("utf-8")
        else:
            payload = body
        if payload is not None and "Content-Type" not in req_headers:
            req_headers["Content-Type"] = "application/json"
        conn.request(method, path, body=payload, headers=req_headers)
        resp = conn.getresponse()
        raw_body = resp.read()
        return resp.status, raw_body
    finally:
        conn.close()


def wait_for_health(host: str, port: int, token: str, deadline_sec: float = 20.0) -> None:
    """Poll `norn dev` /health until ready or raise TimeoutError."""
    end = time.monotonic() + deadline_sec
    last_err = ""
    while time.monotonic() < end:
        try:
            status, body = http_request(
                host,
                port,
                "GET",
                "/health",
                headers={"X-Norn-Dev-Token": token},
                timeout=2.0,
            )
            if status == 200:
                return
            last_err = f"status={status} body={body!r}"
        except OSError as err:
            last_err = str(err)
        time.sleep(0.05)
    raise TimeoutError(f"norn dev at {host}:{port} did not become healthy: {last_err}")
