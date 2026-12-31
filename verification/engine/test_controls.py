import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import controls
import impact
from controls import (
    BRIDGES,
    COMPOSITIONS,
    CONTROLS,
    EVOLUTION_CLI_PROFILE,
    EVOLUTION_ENGINE_PROFILE,
    FORMAL_MANIFEST,
    LOCAL_COMPOSITIONS,
    ROOT,
    RUNTIME_PROFILE,
    _cargo_test_command,
    bridge_material,
    main,
    mutate,
    parse_mode,
    resolve_norn_cell_library,
    run,
)


def artifact(name, *filenames):
    return json.dumps({
        "reason": "compiler-artifact",
        "target": {"name": name},
        "filenames": [str(path) for path in filenames],
    })


class ResolveNornCellLibraryTests(unittest.TestCase):
    def test_stops_when_no_library_is_found(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            other = root / "libnorn_ir-1.rlib"
            other.write_bytes(b"")
            meta = root / "libnorn_cell-1.rmeta"
            meta.write_bytes(b"")
            stdout = "\n".join([
                json.dumps({"reason": "build-finished", "success": True}),
                artifact("norn_ir", other),
                artifact("norn_cell", meta),
            ])
            with self.assertRaisesRegex(ValueError, "missing norn_cell rlib artifact"):
                resolve_norn_cell_library(stdout)

    def test_stops_when_more_than_one_library_is_found(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first = root / "libnorn_cell-a.rlib"
            second = root / "libnorn_cell-b.rlib"
            first.write_bytes(b"a")
            second.write_bytes(b"b")
            stdout = "\n".join([
                artifact("norn-cell", first),
                artifact("norn_cell", second),
            ])
            with self.assertRaisesRegex(ValueError, "ambiguous norn_cell artifacts"):
                resolve_norn_cell_library(stdout)

    def test_accepts_one_library_and_same_file_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            deps = root / "deps"
            deps.mkdir()
            rlib = root / "libnorn_cell.rlib"
            rlib.write_bytes(b"cell")
            linked = deps / "libnorn_cell-hash.rlib"
            os.link(rlib, linked)
            dep = deps / "libnorn_ir-hash.rmeta"
            dep.write_bytes(b"ir")
            stdout = "\n".join([
                artifact("norn_ir", dep),
                artifact("norn_cell", rlib),
                artifact("norn-cell", linked),
            ])
            library, search = resolve_norn_cell_library(stdout)
            self.assertTrue(library.samefile(rlib))
            self.assertEqual(
                search,
                ["-L", f"dependency={root}", "-L", f"dependency={deps}"],
            )


class ParseModeTests(unittest.TestCase):
    def test_accepts_known_modes_and_rejects_unknown_flags(self):
        self.assertEqual(parse_mode(["--engine-runtime"]), "engine-runtime")
        self.assertEqual(parse_mode(["--match-runtime"]), "match-runtime")
        self.assertEqual(parse_mode(["--batch-runtime"]), "batch-runtime")
        self.assertEqual(parse_mode(["--evolution-engine-runtime"]), "evolution-engine-runtime")
        self.assertEqual(parse_mode(["--evolution-cli-runtime"]), "evolution-cli-runtime")
        for invalid in (
            [],
            ["--all"],
            ["--formal"],
            ["--runtime"],
            ["--unknown"],
            ["--evolution-runtime"],
            ["--formal", "--engine-runtime"],
            ["--engine-runtime", "--match-runtime"],
            ["--match-runtime", "--batch-runtime"],
            ["--engine-runtime", "--evolution-engine-runtime"],
            ["--evolution-engine-runtime", "--evolution-cli-runtime"],
            ["formal"],
            ["runtime"],
            ["engine-runtime"],
            ["evolution-engine-runtime"],
        ):
            with self.assertRaises(ValueError):
                parse_mode(invalid)
        with self.assertRaisesRegex(ValueError, "unsupported controls mode: formal"):
            run(Path("/tmp"), mode="formal")
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            self.assertEqual(main(["--formal"]), 2)
        self.assertNotIn("--formal", stderr.getvalue())
        for removed in ("run_formal", "check_module", "check_bridge", "verify", "fails_postcondition", "require_rejection"):
            self.assertFalse(hasattr(controls, removed), removed)


class CargoTestCommandTests(unittest.TestCase):
    def test_profile_parameter_and_no_run_flag(self):
        self.assertEqual(RUNTIME_PROFILE, "dev")
        self.assertEqual(EVOLUTION_ENGINE_PROFILE, "dev")
        self.assertIsNone(EVOLUTION_CLI_PROFILE)
        self.assertEqual(
            _cargo_test_command(("-p", "norn-cell", "--lib"), Path("/tmp/t"), profile="dev", no_run=True),
            ["cargo", "test", "--profile", "dev", "--no-run", "--locked", "-p", "norn-cell", "--lib", "--target-dir", "/tmp/t"],
        )
        self.assertEqual(
            _cargo_test_command(
                ("-p", "norn-cell", "--lib"),
                Path("/tmp/t"),
                profile="dev",
                tests=["a::b"],
            ),
            [
                "cargo", "test", "--profile", "dev", "--locked", "-p", "norn-cell", "--lib",
                "--target-dir", "/tmp/t", "--", "--exact", "a::b",
            ],
        )
        self.assertEqual(
            _cargo_test_command(("-p", "norn-cli", "--bin", "norn"), Path("/tmp/t"), profile=None, no_run=True),
            ["cargo", "test", "--no-run", "--locked", "-p", "norn-cli", "--bin", "norn", "--target-dir", "/tmp/t"],
        )

    def test_clean_cargo_env_removes_cache_credentials_and_evolution_suites_share_package_set(self):
        cleaned = controls._clean_cargo_env({
            "PATH": "/usr/bin",
            "AWS_ACCESS_KEY_ID": "k",
            "AWS_SECRET_ACCESS_KEY": "s",
            "NORN_MBX_BUCKET": "b",
            "MBX_REMOTE_URL": "s3://b",
        })
        self.assertEqual(cleaned["PATH"], "/usr/bin")
        for key in controls.CACHE_CREDENTIAL_ENV_KEYS:
            self.assertNotIn(key, cleaned)
        self.assertEqual(
            controls.EVOLUTION_ENGINE_SUITES["cell_engine_release"][0],
            controls.EVOLUTION_ENGINE_SUITES["evolution_bounds"][0],
        )


class FormalManifestTests(unittest.TestCase):
    def test_manifest_counts_and_every_control_and_bridge_mutates(self):
        raw = json.loads(FORMAL_MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(raw["schema"], 1)
        self.assertEqual(len(CONTROLS), 263)
        self.assertEqual(len({item[2] for item in CONTROLS}), 24)
        self.assertEqual(len(BRIDGES), 6)
        self.assertEqual(len(LOCAL_COMPOSITIONS), 5)
        self.assertEqual(set(BRIDGES) & set(LOCAL_COMPOSITIONS), set())
        self.assertEqual(len(COMPOSITIONS), 11)
        for name, _law, module, function, before, after in CONTROLS:
            source = (ROOT / module).read_text(encoding="utf-8")
            mutated, lines = mutate(source, function, before, after)
            self.assertNotEqual(mutated, source, name)
            self.assertGreater(len(lines), 0, name)
        for key in COMPOSITIONS:
            material, mutants = bridge_material(key)
            self.assertEqual(material["implementation_correspondence"], "structural", key)
            self.assertEqual(len(material["rejected_mutants"]), len(mutants), key)


class RetiredObligationTests(unittest.TestCase):
    def test_pins_leave_only_with_their_retired_module(self):
        pins = impact.parse_obligations((ROOT / impact.OBLIGATIONS).read_text())
        layers = impact.tomllib.loads((ROOT / impact.SPEC).read_text())["layers"]
        for module in pins:
            after = {name: value for name, value in pins.items() if name != module}
            record = {"retired": {"example": {"units": [module]}}}
            with self.assertRaises(ValueError):
                impact.changed_obligation_domains(pins, after, layers, impact.retired_units({}))
            self.assertEqual(
                impact.changed_obligation_domains(pins, after, layers, impact.retired_units(record)), set())
            fewer = {**pins, module: dict(list(pins[module].items())[1:])}
            with self.assertRaises(ValueError):
                impact.changed_obligation_domains(pins, fewer, layers, impact.retired_units(record))


if __name__ == "__main__":
    unittest.main()
