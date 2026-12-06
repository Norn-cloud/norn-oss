#!/usr/bin/env python3
from __future__ import annotations

import sys


def selection(shard: str, scope: list[str]) -> list[str]:
    if shard != "all":
        raise SystemExit(f"unknown test shard: {shard}")
    return [*scope, "--locked", "--ignore-default-filter"]


def main(argv: list[str]) -> int:
    if not argv:
        raise SystemExit("usage: rust_shards.py all [SCOPE...]")
    print("\n".join(selection(argv[0], argv[1:])))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
