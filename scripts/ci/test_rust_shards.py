#!/usr/bin/env python3
import unittest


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


class ShardTests(unittest.TestCase):
    def test_full_workspace_scope(self):
        self.assertEqual(shards.selection("all", ["--workspace"]),
                         ["--workspace", "--locked", "--ignore-default-filter"])

    def test_affected_scope_preserves_package_exclusions(self):
        scope = ["--workspace", "--exclude", "norn-cell", "--exclude", "norn-api"]
        self.assertEqual(shards.selection("all", scope),
                         [*scope, "--locked", "--ignore-default-filter"])

    def test_unknown_shards_are_refused(self):
        for name in ("rest-1", "rest-2", ""):
            with self.subTest(name=name), self.assertRaises(SystemExit):
                shards.selection(name, [])


if __name__ == "__main__":
    unittest.main()
