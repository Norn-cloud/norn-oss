#!/usr/bin/env python3
from __future__ import annotations

import sys
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PARTS = 2
USAGE = "usage: rust_shards.py SHARD [SCOPE...] (rest-1 .. rest-2, or all) | rust_shards.py list"

# `native-1` also runs `scripts:runnable-status`, which builds and runs tests in
# `norn-cell` and `norn-ir`. Keep those two crates (plus `norn-kernel` and leaf
# crates already compiled as `norn-cell` dependencies) in `rest-1`, and assign
# the remaining heavy suites (`norn-checker`, `norn-cell-do`, `norn-api`) to
# `rest-2` so both CI shards finish together without duplicate crate builds.
SHARD_1_PACKAGES: frozenset[str] = frozenset({
    "norn-authz",
    "norn-builtins",
    "norn-canonical",
    "norn-cell",
    "norn-datalog",
    "norn-formats",
    "norn-ir",
    "norn-kernel",
})


def shards() -> list[str]:
    return [f"rest-{index}" for index in range(1, PARTS + 1)]


def workspace_packages(root: Path = REPO) -> list[str]:
    with (root / "Cargo.toml").open("rb") as source:
        members = tomllib.load(source)["workspace"]["members"]
    names = []
    for member in members:
        with (root / member / "Cargo.toml").open("rb") as source:
            names.append(tomllib.load(source)["package"]["name"])
    return sorted(names)


def _in_scope_packages(scope: list[str], packages: list[str]) -> tuple[list[str], list[str]]:
    excluded: set[str] = set()
    explicit: set[str] = set()
    extra: list[str] = []
    index = 0
    while index < len(scope):
        arg = scope[index]
        if arg == "--workspace":
            index += 1
        elif arg == "--exclude" and index + 1 < len(scope):
            excluded.add(scope[index + 1])
            index += 2
        elif arg in {"-p", "--package"} and index + 1 < len(scope):
            explicit.add(scope[index + 1])
            index += 2
        else:
            extra.append(arg)
            index += 1
    if explicit:
        selected = [pkg for pkg in packages if pkg in explicit and pkg not in excluded]
    else:
        selected = [pkg for pkg in packages if pkg not in excluded]
    return selected, extra


def selection(shard: str, scope: list[str], root: Path = REPO) -> list[str]:
    base = [*scope, "--locked", "--ignore-default-filter"]
    if shard == "all":
        return base
    if shard not in shards():
        raise SystemExit(f"unknown test shard: {shard}")
    packages = workspace_packages(root)
    unknown = sorted(SHARD_1_PACKAGES - set(packages))
    if unknown:
        raise SystemExit(f"SHARD_1_PACKAGES names crates outside the workspace: {' '.join(unknown)}")
    in_scope, extra = _in_scope_packages(scope, packages)
    if shard == "rest-1":
        chosen = [pkg for pkg in in_scope if pkg in SHARD_1_PACKAGES]
    else:
        chosen = [pkg for pkg in in_scope if pkg not in SHARD_1_PACKAGES]
    if not chosen:
        return []
    pkg_args = [arg for pkg in chosen for arg in ("-p", pkg)]
    return [*pkg_args, *extra, "--locked", "--ignore-default-filter"]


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
