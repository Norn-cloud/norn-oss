#!/usr/bin/env python3
import collections
import hashlib
import re
import unittest
from pathlib import Path


def _sibling(name, directory=None):
    """Load sibling module `name` from its source by explicit path: never through sys.path,
    never from a bytecode cache, never a same-named module loaded some other way."""
    import pathlib
    import sys
    import types

    path = (directory or pathlib.Path(__file__).resolve().parent) / f"{name}.py"
    loaded = sys.modules.get(name)
    if getattr(loaded, "__norn_sibling__", None) == str(path):
        return loaded
    module = types.ModuleType(name)
    module.__file__ = str(path)
    module.__dict__["__norn_sibling__"] = str(path)
    sys.modules[name] = module
    try:
        exec(compile(path.read_bytes(), str(path), "exec", dont_inherit=True), module.__dict__)
    except BaseException:
        del sys.modules[name]
        raise
    return module


shards = _sibling("rust_shards")
MOON = Path(__file__).resolve().parents[2] / "moon.yml"


def partition(arguments):
    spec = arguments[arguments.index("--partition") + 1] if "--partition" in arguments else None
    if spec is None:
        return None
    match = re.fullmatch(r"hash:(\d+)/(\d+)", spec)
    assert match is not None
    return int(match.group(1)), int(match.group(2))


def selects(arguments, test):
    chosen = partition(arguments)
    if chosen is None:
        return True
    index, total = chosen
    bucket = int.from_bytes(hashlib.sha256(test.encode()).digest()[:8], "big") % total + 1
    return bucket == index


class ShardTests(unittest.TestCase):
    def test_every_shard_partitions_the_same_total(self):
        found = [partition(shards.selection(name, [])) for name in shards.shards()]
        self.assertEqual(sorted(index for index, _ in found), list(range(1, shards.PARTS + 1)))
        self.assertEqual({total for _, total in found}, {shards.PARTS})

    def test_shards_select_every_fake_test_exactly_once(self):
        tests = [f"norn-crate-{crate}::suite::case_{case}" for crate in range(12) for case in range(97)]
        counts = collections.Counter(
            test for name in shards.shards() for test in tests if selects(shards.selection(name, []), test))
        self.assertEqual(set(counts), set(tests))
        self.assertEqual(set(counts.values()), {1})

    def test_all_selects_everything_and_keeps_the_scope(self):
        arguments = shards.selection("all", ["--workspace", "--exclude", "norn-cli"])
        self.assertIsNone(partition(arguments))
        self.assertEqual(arguments[:3], ["--workspace", "--exclude", "norn-cli"])
        self.assertIn("--locked", arguments)
        self.assertIn("--ignore-default-filter", arguments)

    def test_unknown_shards_are_refused(self):
        for name in ("rest-0", "rest-4", "heavy-1", "rest-", "inventory", ""):
            with self.assertRaises(SystemExit):
                shards.selection(name, [])

    def test_moon_runs_every_shard_in_exactly_one_task(self):
        runs = re.findall(r'command: "bash scripts/ci/rust-nextest\.sh ([^"]*)"', MOON.read_text(encoding="utf-8"))
        named = collections.Counter(name for run in runs for name in run.split() if name != "all")
        self.assertEqual(sorted(named), sorted(shards.shards()))
        self.assertEqual(set(named.values()), {1})
        self.assertIn("all", runs)


if __name__ == "__main__":
    unittest.main()
