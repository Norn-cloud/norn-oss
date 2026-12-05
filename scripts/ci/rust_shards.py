#!/usr/bin/env python3
from __future__ import annotations

import sys

PARTS = 2
USAGE = "usage: rust_shards.py SHARD [SCOPE...] (rest-1 .. rest-2, or all) | rust_shards.py list"


def shards() -> list[str]:
    return [f"rest-{index}" for index in range(1, PARTS + 1)]


def selection(shard: str, scope: list[str]) -> list[str]:
    base = [*scope, "--locked", "--ignore-default-filter"]
    if shard == "all":
        return base
    if shard not in shards():
        raise SystemExit(f"unknown test shard: {shard}")
    index = shards().index(shard) + 1
    return [*base, "--partition", f"count:{index}/{PARTS}"]


def main(argv: list[str]) -> int:
    if not argv:
        raise SystemExit(USAGE)
    if argv[0] == "list":
        print("\n".join(shards()))
        return 0
    args = selection(argv[0], argv[1:])
    if args:
        print("\n".join(args))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
