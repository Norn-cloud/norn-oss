#!/usr/bin/env python3
"""Acquire checksum-pinned interoperability test schemas outside the source tree."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import time
import tempfile
import urllib.request
import zipfile
ROOT = Path(__file__).resolve().parents[2]

def acquire_interop(output):
    lock = json.loads((ROOT / "scripts/importers/erpnext-runtime.lock.json").read_text())
    # Bound simultaneous requests across the independent schema hosts.
    # Publish and extract in lockfile order, propagating each worker error.
    with ThreadPoolExecutor(max_workers=4) as pool:
        for name, pin, raw in pool.map(load_pin, lock["interop"].items()):
            (output / name).write_bytes(raw)
            if "members" in pin:
                extract(raw, pin, output / pin["extractTo"])


def load_pin(item):
    name, pin = item
    raw = cached(name, pin["sha256"])
    if raw is None:
        accept = "text/turtle" if name.endswith(".ttl") else "application/json, application/rdf+xml;q=0.9, */*;q=0.1"
        raw = fetch(pin["url"], accept)
        if hashlib.sha256(raw).hexdigest() != pin["sha256"]:
            raise ValueError(f"pinned interop digest mismatch: {name}")
        store(name, raw)
    return name, pin, raw


# An archive pin lists the members tests read, each with its own digest; only
# those members are written, under plain names.
def extract(raw, pin, directory):
    directory.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        for member, digest in pin["members"].items():
            if Path(member).name != member:
                raise ValueError(f"archive member must be a plain name: {member}")
            data = archive.read(member)
            if hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f"pinned archive member digest mismatch: {member}")
            (directory / member).write_bytes(data)


# Optional digest-checked cache: CI restores it so upstream DNS or host outages
# do not fail every job. A cached file is used only if its digest matches the pin,
# and cache I/O is best-effort: an unreadable or read-only cache is a miss.
def cache_dir():
    raw = os.environ.get("NORN_INTEROP_CACHE", "")
    if not raw:
        return None
    path = Path(os.path.expanduser(raw)).resolve()
    if path == ROOT or ROOT in path.parents:
        raise ValueError("NORN_INTEROP_CACHE must remain outside the source tree")
    return path


def cached(name, digest):
    directory = cache_dir()
    if directory is None:
        return None
    try:
        raw = (directory / name).read_bytes()
    except OSError:
        return None
    return raw if hashlib.sha256(raw).hexdigest() == digest else None


def store(name, raw):
    directory = cache_dir()
    if directory is None:
        return
    try:
        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=directory, prefix=".norn-interop-") as temporary:
            pending = Path(temporary) / "schema"
            pending.write_bytes(raw)
            pending.replace(directory / name)
    except OSError:
        pass


def fetch(url, accept, attempts=5):
    request = urllib.request.Request(url, headers={
        "User-Agent": "Norn-runtime-test-inputs/1.0", "Accept": accept,
    })
    for attempt in range(attempts):
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return response.read()
        except (OSError, http.client.HTTPException):
            if attempt == attempts - 1:
                raise
            time.sleep(2 ** (attempt + 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--interop-only", action="store_true", required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    if output == ROOT or ROOT in output.parents:
        raise ValueError("upstream test inputs must remain outside the source tree")
    output.mkdir(parents=True, exist_ok=True)
    acquire_interop(output)

if __name__ == "__main__":
    main()
