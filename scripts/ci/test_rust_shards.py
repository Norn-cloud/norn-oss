#!/usr/bin/env python3
import collections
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


class ShardTests(unittest.TestCase):
    def test_shards_use_count_partitions_with_the_same_scope(self):
        for scope in (["--workspace"], ["--workspace", "--exclude", "norn-cli"]):
            for index in (1, 2):
                with self.subTest(scope=scope, index=index):
                    self.assertEqual(
                        shards.selection(f"rest-{index}", scope),
                        [*scope, "--locked", "--ignore-default-filter", "--partition", f"count:{index}/2"],
                    )

    def test_all_selects_everything_and_keeps_the_scope(self):
        arguments = shards.selection("all", ["--workspace", "--exclude", "norn-cli"])
        self.assertEqual(arguments[:3], ["--workspace", "--exclude", "norn-cli"])
        self.assertIn("--locked", arguments)
        self.assertIn("--ignore-default-filter", arguments)

    def test_unknown_shards_are_refused(self):
        for name in ("rest-0", "rest-3", "heavy-1", "rest-", "inventory", ""):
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
