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
    RUNTIME_MANIFEST,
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
            run(Path("/tmp"), "formal", {})
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            self.assertEqual(main(["--formal"]), 2)
            self.assertEqual(main(["--formal", "--inputs", "inputs.json"]), 2)
            self.assertEqual(main(["--engine-runtime"]), 2)
            self.assertEqual(main(["--engine-runtime", "--inputs", ""]), 2)
        self.assertNotIn("--formal", stderr.getvalue())
        self.assertEqual(stderr.getvalue().count("--inputs <file>"), 4)
        for removed in ("run_formal", "check_module", "check_bridge", "verify", "fails_postcondition", "require_rejection"):
            self.assertFalse(hasattr(controls, removed), removed)


class SealedInputTests(unittest.TestCase):
    def sealed(self, *paths):
        return {path: controls.sha((ROOT / path).read_bytes()) for path in paths}

    def manifests(self):
        members = controls.tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["members"]
        return ["Cargo.toml", *(f"{member}/Cargo.toml" for member in members)]

    def test_checkout_holds_only_sealed_files_and_empty_targets(self):
        source = "crates/norn-match/src/lib.rs"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp) / "work"
            files = self.sealed(*self.manifests(), source)
            controls.checkout(work, files, {source: files[source]})
            found = {str(path.relative_to(work)): path for path in work.rglob("*") if path.is_file()}
            for path, digest in files.items():
                self.assertEqual(controls.sha(found.pop(path).read_bytes()), digest)
            self.assertIn("crates/norn-api/src/lib.rs", found)
            self.assertFalse(any(path.startswith("crates/norn-match/") for path in found))
            self.assertTrue(all(path.stat().st_size == 0 for path in found.values()))

    def test_checkout_refuses_changed_missing_and_unsealed_inputs(self):
        source = "crates/norn-match/src/lib.rs"
        files = self.sealed(*self.manifests(), source)
        for changed, required, error in (
            ({**files, source: "0" * 64}, {}, f"changed control input {source}"),
            (files, {source: "0" * 64}, f"control input is not sealed: {source}"),
            (files, {"crates/norn-match/src/compile.rs": "0" * 64}, "control input is not sealed"),
        ):
            with tempfile.TemporaryDirectory() as tmp, self.assertRaisesRegex(ValueError, error):
                controls.checkout(Path(tmp) / "work", changed, required)
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(FileNotFoundError):
            controls.checkout(Path(tmp) / "work", {**files, "crates/norn-match/src/absent.rs": "0" * 64}, {})

    def test_read_inputs_refuses_other_suites_and_outside_paths(self):
        good = {"schema": 1, "suite": "match-runtime", "files": {"Cargo.toml": "0" * 64}}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "inputs.json"
            path.write_text(json.dumps(good))
            self.assertEqual(controls.read_inputs(path, "match-runtime"), good["files"])
            for change in ({"schema": 2}, {"suite": "engine-runtime"}, {"files": {}}, {"files": []},
                           {"files": {"/etc/hosts": "0" * 64}}, {"files": {"crates/../../x": "0" * 64}}):
                path.write_text(json.dumps({**good, **change}))
                with self.assertRaises(ValueError):
                    controls.read_inputs(path, "match-runtime")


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
            "ACTIONS_ID_TOKEN_REQUEST_URL": "https://token.example",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "jwt",
            "ACTIONS_ID_TOKEN_REQUEST_EXTRA": "extra",
            "AWS_ACCESS_KEY_ID": "k",
            "AWS_SECRET_ACCESS_KEY": "s",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN": "tok",
            "AWS_WEB_IDENTITY_TOKEN_FILE": "/tmp/token",
            "AWS_SHARED_CREDENTIALS_FILE": "/tmp/creds",
            "NORN_MBX_BUCKET": "b",
            "NORN_MBX_NAMESPACE": "norn-oss-controls",
            "NORN_SCCACHE_SESSION_TOKEN": "st",
            "MBX_REMOTE_URL": "s3://b",
            "MBX_REMOTE_S3_REGION": "auto",
            "MBX_REMOTE_CUSTOM": "x",
        })
        self.assertEqual(cleaned["PATH"], "/usr/bin")
        for key in (
            *controls.CACHE_CREDENTIAL_ENV_KEYS,
            "ACTIONS_ID_TOKEN_REQUEST_EXTRA",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "NORN_SCCACHE_SESSION_TOKEN",
            "MBX_REMOTE_CUSTOM",
        ):
            self.assertNotIn(key, cleaned)
        self.assertEqual(
            controls.EVOLUTION_ENGINE_SUITES["cell_engine_release"][0],
            controls.EVOLUTION_ENGINE_SUITES["evolution_bounds"][0],
        )

    def test_strip_mbx_incompatible_rustflags_and_fallback_when_mbx_absent_or_setup_fails(self):
        self.assertEqual(
            controls._strip_mbx_incompatible_rustflags(
                "-C linker-features=-lld -C link-arg=-fuse-ld=mold -C target-cpu=native"
            ),
            "-C target-cpu=native",
        )
        self.assertEqual(
            controls._strip_mbx_incompatible_rustflags("-Clinker-features=-lld -Clink-arg=-fuse-ld=mold"),
            "",
        )
        build_env, run_env, mutant_env = controls._prepare_cargo_envs(
            {
                "PATH": "",
                "NORN_MBX_BUCKET": "b",
                "NORN_MBX_ENDPOINT": "https://s3.example",
                "AWS_ACCESS_KEY_ID": "k",
                "AWS_SECRET_ACCESS_KEY": "s",
                "AWS_CONTAINER_AUTHORIZATION_TOKEN": "tok",
                "NORN_SCCACHE_SESSION_TOKEN": "st",
                "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "jwt",
            },
            enable_mbx=True,
        )
        self.assertEqual(build_env, run_env)
        self.assertEqual(run_env, mutant_env)
        for key in (
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "NORN_MBX_BUCKET",
            "NORN_SCCACHE_SESSION_TOKEN",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
        ):
            self.assertNotIn(key, build_env)
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp) / "bin"
            bin_dir.mkdir()
            bad_mbx = bin_dir / "mbx"
            bad_mbx.write_text("#!/bin/sh\necho broken >&2\nexit 1\n")
            bad_mbx.chmod(0o755)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                fb_build, fb_run, fb_mutant = controls._prepare_cargo_envs(
                    {
                        "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
                        "NORN_MBX_BUCKET": "b",
                        "NORN_MBX_ENDPOINT": "https://s3.example",
                        "AWS_ACCESS_KEY_ID": "k",
                        "AWS_SECRET_ACCESS_KEY": "s",
                    },
                    enable_mbx=True,
                )
            self.assertIn("mbx setup fallback", stderr.getvalue())
            self.assertIn("broken", stderr.getvalue())
            self.assertEqual(fb_build, fb_run)
            self.assertEqual(fb_run, fb_mutant)
            self.assertEqual(fb_run["CARGO_INCREMENTAL"], "1")
            self.assertNotIn("AWS_ACCESS_KEY_ID", fb_run)

    def test_prepare_cargo_envs_strips_oidc_in_build_and_forces_offline_in_run_and_mutant(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            xdg_data = root / "data"
            shim_dir = xdg_data / "mbx" / "bin"
            fake_mbx = bin_dir / "mbx"
            fake_mbx.write_text(
                f"#!/bin/sh\nmkdir -p {shim_dir}\nprintf '#!/bin/sh\\nexit 0\\n' > {shim_dir}/cargo\nchmod +x {shim_dir}/cargo\n"
            )
            fake_mbx.chmod(0o755)
            build_env, run_env, mutant_env = controls._prepare_cargo_envs(
                {
                    "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
                    "HOME": str(root),
                    "XDG_DATA_HOME": str(xdg_data),
                    "NORN_MBX_BUCKET": "bucket",
                    "NORN_MBX_ENDPOINT": "https://s3.example",
                    "NORN_MBX_MODE": "read-only",
                    "NORN_MBX_NAMESPACE": "norn-oss-controls",
                    "AWS_ACCESS_KEY_ID": "key",
                    "AWS_SECRET_ACCESS_KEY": "secret",
                    "AWS_CONTAINER_AUTHORIZATION_TOKEN": "tok",
                    "NORN_SCCACHE_SESSION_TOKEN": "st",
                    "ACTIONS_ID_TOKEN_REQUEST_URL": "https://oidc.example",
                    "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "jwt",
                    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS": "-C linker-features=-lld -C link-arg=-fuse-ld=mold",
                },
                enable_mbx=True,
            )
            self.assertEqual(build_env["MBX_REMOTE_URL"], "s3://bucket/mbx-oss")
            self.assertEqual(build_env["MBX_REMOTE_NAMESPACE"], "norn-oss-controls")
            self.assertEqual(build_env["MBX_REMOTE_MODE"], "read-only")
            self.assertEqual(build_env["CARGO_INCREMENTAL"], "0")
            self.assertEqual(build_env["CARGO"], str(shim_dir / "cargo"))
            self.assertNotIn("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", build_env)
            self.assertNotIn("ACTIONS_ID_TOKEN_REQUEST_URL", build_env)
            self.assertNotIn("ACTIONS_ID_TOKEN_REQUEST_TOKEN", build_env)
            self.assertEqual(run_env["CARGO_INCREMENTAL"], "0")
            self.assertEqual(run_env["MBX_SHARED_INCREMENTAL"], "false")
            self.assertEqual(mutant_env["CARGO_INCREMENTAL"], "1")
            self.assertEqual(mutant_env["MBX_SHARED_INCREMENTAL"], "true")
            for phase_env in (run_env, mutant_env):
                self.assertEqual(phase_env["CARGO"], str(shim_dir / "cargo"))
                self.assertEqual(phase_env["MBX_REMOTE_URL"], "")
                self.assertEqual(phase_env["AWS_EC2_METADATA_DISABLED"], "true")
                self.assertNotIn("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", phase_env)
                for key in (
                    "AWS_ACCESS_KEY_ID",
                    "AWS_SECRET_ACCESS_KEY",
                    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
                    "NORN_MBX_BUCKET",
                    "NORN_SCCACHE_SESSION_TOKEN",
                    "ACTIONS_ID_TOKEN_REQUEST_URL",
                    "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
                    "MBX_REMOTE_MODE",
                    "MBX_REMOTE_S3_ENDPOINT",
                ):
                    self.assertNotIn(key, phase_env)

    def test_work_dir_refuses_relative_and_existing_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            inputs = Path(tmp) / "inputs.json"
            inputs.write_text(json.dumps({"schema": 1, "suite": "engine-runtime", "files": {"Cargo.toml": "0" * 64}}))
            old = os.environ.get("NORN_CONTROLS_WORK_DIR")
            try:
                for value, expected in (
                    ("relative/path", "controls work directory must be absolute"),
                    (tmp, "controls work directory already exists"),
                ):
                    os.environ["NORN_CONTROLS_WORK_DIR"] = value
                    stderr = io.StringIO()
                    with contextlib.redirect_stderr(stderr):
                        self.assertEqual(main(["--engine-runtime", "--inputs", str(inputs)]), 1)
                    self.assertIn(expected, stderr.getvalue())
            finally:
                if old is None:
                    os.environ.pop("NORN_CONTROLS_WORK_DIR", None)
                else:
                    os.environ["NORN_CONTROLS_WORK_DIR"] = old


class RuntimeRegistrationTests(unittest.TestCase):
    def test_registered_source_contains_each_runtime_test(self):
        for name, (suite, test, _, _) in controls.ENGINE_RUNTIME.items():
            source = ROOT / controls.SUITES[suite][2]
            self.assertIn(f"fn {test}(", source.read_text(encoding="utf-8"), name)


def read_manifest(path):
    def unique(pairs):
        if len(dict(pairs)) != len(pairs):
            raise ValueError(f"{path}: repeated key in {[key for key, _ in pairs]}")
        return dict(pairs)

    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)


class RuntimeManifestTests(unittest.TestCase):
    def test_every_listed_fault_probe_and_example_reaches_its_report(self):
        raw = read_manifest(RUNTIME_MANIFEST)
        self.assertEqual(raw["schema"], 1)
        reports = {
            "runtime": controls.runtime_material,
            "match_runtime": controls.match_material,
            "batch_runtime": controls.batch_material,
            "evolution_engine_runtime": controls.evolution_engine_runtime_material,
            "evolution_cli_runtime": controls.evolution_cli_runtime_material,
        }
        self.assertEqual(set(raw["groups"]), set(reports))
        for group, material in reports.items():
            listed = raw["groups"][group]
            names = [name for kind in ("faults", "probes", "examples") for name in listed.get(kind, {})]
            self.assertTrue(listed["faults"], group)
            self.assertEqual(sorted(material()[0]["rejected_mutants"]), sorted(names), group)


class FormalManifestTests(unittest.TestCase):
    def test_manifest_names_and_every_control_and_bridge_mutates(self):
        raw = read_manifest(FORMAL_MANIFEST)
        self.assertEqual(raw["schema"], 1)
        names = [control["name"] for control in raw["controls"]]
        self.assertTrue(names)
        self.assertEqual(len(set(names)), len(names))
        self.assertEqual([item[0] for item in CONTROLS], names)
        self.assertTrue(raw["bridges"] and raw["local_compositions"])
        self.assertEqual(set(BRIDGES), set(raw["bridges"]))
        self.assertEqual(set(LOCAL_COMPOSITIONS), set(raw["local_compositions"]))
        self.assertEqual(set(BRIDGES) & set(LOCAL_COMPOSITIONS), set())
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
