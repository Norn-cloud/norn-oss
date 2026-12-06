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


def selected_packages(arguments):
    packages = []
    index = 0
    while index < len(arguments):
        if arguments[index] in {"-p", "--package"} and index + 1 < len(arguments):
            packages.append(arguments[index + 1])
            index += 2
        else:
            index += 1
    return packages


class ShardTests(unittest.TestCase):
    def test_shards_partition_every_workspace_package_exactly_once(self):
        workspace = shards.workspace_packages()
        counts = collections.Counter(
            pkg
            for name in shards.shards()
            for pkg in selected_packages(shards.selection(name, ["--workspace"]))
        )
        self.assertEqual(set(counts), set(workspace))
        self.assertEqual(set(counts.values()), {1})

    def test_rest_1_keeps_runnable_status_crates(self):
        rest_1 = set(selected_packages(shards.selection("rest-1", ["--workspace"])))
        self.assertIn("norn-cell", rest_1)
        self.assertIn("norn-checker", rest_1)
        self.assertIn("norn-ir", rest_1)

    def test_rest_2_takes_heavy_non_runnable_status_crates(self):
        rest_2 = set(selected_packages(shards.selection("rest-2", ["--workspace"])))
        for crate in ("norn-cell-do", "norn-api"):
            self.assertIn(crate, rest_2)

    def test_narrowed_scope_omits_empty_shard(self):
        workspace = shards.workspace_packages()
        scope = ["--workspace"]
        for pkg in workspace:
            if pkg != "norn-cell-do":
                scope.extend(("--exclude", pkg))
        self.assertEqual(shards.selection("rest-1", scope), [])
        rest_2 = shards.selection("rest-2", scope)
        self.assertEqual(selected_packages(rest_2), ["norn-cell-do"])
        self.assertIn("--locked", rest_2)
        self.assertIn("--ignore-default-filter", rest_2)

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
