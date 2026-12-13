#!/usr/bin/env python3
"""affected.py and moon_crates.py: a pull request runs its guards and what its change reaches.

The Moon queries are replaced by a synthetic task and project graph, so these tests pin the
planning rules: guards always run, full runs keep every group, crate selection follows
production dependencies downstream and one dev-dependency hop, and a shared Rust input
selects every crate.
"""

import hashlib
import io
import json
import os
import shutil
import subprocess
import tempfile
import threading
import tomllib
import unittest
import zipfile
from pathlib import Path
from unittest import mock

import yaml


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


affected = _sibling("affected")
moon_crates = _sibling("moon_crates")


def task(*deps, files=True):
    return {"deps": [{"target": dep} for dep in deps], "inputGlobs": {"**/*": {}} if files else {}}


TASKS = {
    "scripts": {
        "core-checks": task("rust:format", "sdk:test"),
    },
    "rust": {"format": task(), "shared": task(), **{name.split(":")[1]: task() for name in affected.CRATE_SCOPED}},
    "sdk": {"test": task()},
    "wasm": {"target": task()},
}
TASKS["scripts"]["native-1"] = task("rust:tests-1")
TASKS["scripts"]["native-2"] = task("rust:tests-2", "rust:features")
TASKS["scripts"]["checks"] = task("rust:clippy", "wasm:target")
TASKS["scripts"]["docs"] = task("rust:doc", "rust:doctest")
TASKS["rust"]["features"] = task()


class AffectedTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.crates = {"base": [], "mid": ["base"], "leaf": ["mid"], "tester": []}
        self.projects = []
        for name, _deps in self.crates.items():
            (self.root / "crates" / name).mkdir(parents=True)
            (self.root / "crates" / name / "Cargo.toml").write_text(f'[package]\nname = "pkg-{name}"\n')
            metadata = {"devDependsOn": ["mid"]} if name == "tester" else {}
            self.projects.append({"id": name, "source": f"crates/{name}",
                                  "config": {"tags": [affected.CRATE_TAG], "project": {"metadata": metadata}}})

    def tearDown(self):
        self.temporary.cleanup()

    def plan(self, tasks, projects):
        """`projects`: the changed crates; Moon's `--downstream deep` adds their dependents."""
        reached = set(projects)
        while True:
            more = {name for name, deps in self.crates.items() if reached.intersection(deps)} - reached
            if not more:
                break
            reached |= more
        return affected.Plan(TASKS, self.projects, set(tasks), reached, root=self.root)

    def test_full_runs_every_group_whole(self):
        plan = affected.Plan(TASKS, self.projects, None, None, root=self.root)
        self.assertEqual(plan.groups(), ["native-1", "native-2", "checks"])
        self.assertEqual(plan.targets("core"), ["scripts:core"])
        self.assertEqual(plan.targets("native-1"), ["scripts:native-1"])
        self.assertEqual(plan.targets("native-2"), ["scripts:native-2"])
        self.assertEqual(plan.targets("checks"), ["scripts:checks"])
        self.assertEqual(plan.targets("docs"), ["scripts:docs"])
        self.assertIsNone(plan.crates())

    def test_an_unrelated_change_runs_only_the_guards(self):
        plan = self.plan([], [])
        self.assertEqual(plan.targets("core"), ["scripts:secrets", "scripts:guards"])
        self.assertEqual(plan.targets("native-2"), [])
        self.assertEqual(plan.targets("checks"), [])
        self.assertEqual(plan.targets("docs"), [])
        self.assertEqual(plan.groups(), [])
        self.assertEqual(plan.crates(), [])

    @mock.patch.object(affected, "SHARD_1_CRATES", frozenset({"pkg-mid"}))
    def test_a_crate_change_reaches_its_dependents_and_dev_dependents(self):
        plan = self.plan(["rust:tests-1", "rust:clippy", "rust:doctest", "rust:format"], ["mid"])
        self.assertEqual(plan.crates(), ["pkg-leaf", "pkg-mid", "pkg-tester"])
        self.assertEqual(plan.targets("native-1"), ["rust:tests-1"])
        self.assertEqual(plan.targets("checks"), ["rust:clippy"])
        self.assertEqual(plan.targets("docs"), ["rust:doctest"])
        self.assertEqual(plan.targets("core"), ["scripts:secrets", "scripts:guards", "rust:format"])
        self.assertEqual(self.plan(["rust:tests-1"], ["base"]).crates(), ["pkg-base", "pkg-leaf", "pkg-mid", "pkg-tester"])
        self.assertEqual(self.plan(["rust:tests-1"], ["leaf"]).crates(), ["pkg-leaf"])

    def test_private_suite_keeps_shared_and_mixed_changes_broad(self):
        def git(*args):
            subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", *args],
                           cwd=self.root, check=True)

        tests = self.root / "crates/mid/tests"
        tests.mkdir()
        (tests.parent / "Cargo.toml").write_text('[package]\nname="pkg-mid"\n[[test]]\npath="tests/suites.rs"\n')
        (tests / "suites.rs").write_text("mod events;\n")
        module = tests / "events.rs"
        module.write_text("// before")
        consumer = self.root / "crates/leaf/lib.rs"
        git("init", "-q")
        for shared in (False, True):
            consumer.write_text('#[path = "../mid/tests/events.rs"] mod events;' if shared else "")
            git("add", ".")
            git("commit", "-qm", "base")
            module.write_text(f"// {shared}")
            git("commit", "-qam", "test")
            owner = affected.private_suite_owner("HEAD^", self.projects, self.root)
            self.assertEqual(owner, None if shared else "mid")
            self.assertIsNone(affected.private_suite_owner("HEAD^", [], self.root))
        self.assertIsNone(affected.private_suite_owner("HEAD^^", self.projects, self.root))
        plan = affected.Plan(TASKS, self.projects, {"leaf:fixture-inputs", "rust:tests-2"}, set(),
                             root=self.root, test_owner="mid")
        self.assertEqual(plan.crates(), ["pkg-leaf", "pkg-mid"])

    def test_external_fixtures_add_their_test_owner_to_mixed_edits(self):
        for projects, expected in (([], ["pkg-mid"]), (["leaf"], ["pkg-leaf", "pkg-mid"])):
            plan = self.plan(["mid:fixture-inputs", "rust:tests-2", "rust:clippy"], projects)
            self.assertEqual(plan.crates(), expected)
            self.assertEqual(plan.targets("native-2"), ["rust:tests-2"])
            self.assertEqual(plan.targets("checks"), ["rust:clippy"])

    def test_a_shared_rust_input_selects_every_crate(self):
        plan = self.plan(["rust:shared", "rust:tests-1"], [])
        self.assertIsNone(plan.crates())
        self.assertEqual(plan.targets("native-1"), ["rust:tests-1"])

    def test_workers_reuse_only_the_matching_pr_selection(self):
        plan = self.plan(["rust:tests-2", "rust:clippy"], ["mid"])
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=affected.REPO, text=True).strip()
        with mock.patch.dict(os.environ, NORN_CI_SCOPE="affected", GITHUB_SHA=head, NORN_CI_BASE="base"):
            os.environ["NORN_CI_SELECTION"] = affected.worker_plan(plan, plan.groups())
            for group in ("core", *plan.groups()):
                self.assertEqual(affected.planned_selection(group), [" ".join(plan.crates()), *plan.targets(group)])
            os.environ["NORN_CI_SELECTION"] = os.environ["NORN_CI_SELECTION"].replace("scripts:guards", "--skip")
            with self.assertRaises(SystemExit):
                affected.planned_selection("core")
            os.environ["NORN_CI_BASE"] = "other"
            with self.assertRaises(SystemExit):
                affected.planned_selection("checks")
            os.environ["NORN_CI_SCOPE"] = "full"
            self.assertIsNone(affected.planned_selection("checks"))

    def test_shared_change_needs_only_task_queries(self):
        changed = {"rust": {name: {"target": f"rust:{name}"} for name in ("shared", "tests-1", "tests-2")}}
        with mock.patch.dict(os.environ, NORN_CI_SCOPE="affected", NORN_CI_BASE="HEAD"), \
                mock.patch.object(affected, "_moon", side_effect=[{"tasks": TASKS}, {"tasks": changed}]) as moon:
            plan = affected.load()
        self.assertEqual([call.args[0] for call in moon.call_args_list], ["tasks", "tasks"])
        self.assertIsNone(plan.crates())
        self.assertEqual(plan.groups(), ["native-1", "native-2"])

    def test_a_docs_only_change_in_a_ci_environment_selects_no_rust_crate(self):
        tasks = {project: {name: {**entry, "inputEnv": ["CI", "NORN_CI_TOOLCHAIN", "RUSTFLAGS", "NORN_CI_BASE"]}
                           for name, entry in entries.items()} for project, entries in TASKS.items()}
        ci = {"CI": "true", "NORN_CI_TOOLCHAIN": "abc", "RUSTFLAGS": "-C x", "NORN_CI_BASE": "base",
              "GITHUB_ACTIONS": "true", "PATH": "/usr/bin"}
        env = affected.affected_query_env(ci, tasks)
        self.assertEqual(env, {"GITHUB_ACTIONS": "true", "PATH": "/usr/bin"})
        plan = affected.Plan(tasks, self.projects, set(), set(), root=self.root)
        self.assertEqual(plan.crates(), [])
        self.assertEqual(plan.groups(), [])
        self.assertEqual(plan.targets("native-1"), [])

    def test_a_shared_task_moon_would_hide_in_ci_is_refused(self):
        tasks = {**TASKS, "rust": {**TASKS["rust"], "shared": {**task(), "options": {"runInCI": False}}}}
        with self.assertRaises(SystemExit):
            affected.Plan(tasks, self.projects, set(), set(), root=self.root).crates()

    def test_crate_scoped_tasks_skip_when_no_crate_is_selected(self):
        plan = self.plan(["rust:tests-1", "rust:clippy", "rust:doctest", "rust:features"], [])
        self.assertEqual(plan.targets("native-1"), [])
        self.assertEqual(plan.targets("native-2"), ["rust:features"])
        self.assertEqual(plan.targets("checks"), [])
        self.assertEqual(plan.targets("docs"), [])

    def test_checks_keep_moon_order_when_only_some_tasks_are_affected(self):
        plan = self.plan(["wasm:target", "rust:clippy"], ["base"])
        self.assertEqual(plan.groups(), ["checks"])
        self.assertEqual(plan.targets("checks"), ["rust:clippy", "wasm:target"])

    def test_native_split_only_for_three_builds_after_pruning(self):
        members = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text())["tasks"]["native-2"]["deps"]
        tasks = {**TASKS, "rivet-rust": {"check": task()}, "scripts": {**TASKS["scripts"], "native-2": task(*members)}}
        for mask in range(1 << len(members)):
            subset = [name for i, name in enumerate(members) if mask & (1 << i)]
            plan = affected.Plan(tasks, self.projects, set(subset), {"base"}, root=self.root)
            groups = plan.groups(split_checks=True)
            expected = ["native-tests", "native-aux"] if subset == members else ["native-2"] if subset else []
            self.assertEqual(groups, expected)
            with mock.patch.dict(os.environ, GITHUB_SHA="head", NORN_CI_BASE="base"):
                selected = json.loads(affected.worker_plan(plan, groups))["targets"]
            self.assertEqual([target for group in groups for target in selected[group]], subset)
            if subset == members:
                self.assertEqual(selected["native-tests"], ["rust:tests-2"])
                with mock.patch.object(subprocess, "check_output", return_value="skip"):
                    plan.prune_empty_features()
                self.assertEqual(plan.groups(split_checks=True), ["native-2"])

    def test_checks_shards_partition_every_affected_subset(self):
        checks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text())["tasks"]["checks"]
        members = [name.replace("~:", "scripts:") for name in checks["deps"]]
        tasks = {project: entries.copy() for project, entries in TASKS.items()}
        tasks["scripts"]["checks"] = task(*members)
        for target in members:
            project, name = target.split(":")
            tasks.setdefault(project, {})[name] = task()
        for mask in range(1 << len(members)):
            subset = [name for i, name in enumerate(members) if mask & (1 << i)]
            plan = affected.Plan(tasks, self.projects, set(subset), {"base"}, root=self.root)
            groups = plan.groups(split_checks=True)
            selected = [plan.targets(group) for group in groups]
            self.assertTrue(all(selected))
            self.assertCountEqual([name for shard in selected for name in shard], subset)
            for shard in selected:
                self.assertEqual(shard, [name for name in subset if name in shard])
            if subset and affected.CHECKS_LINT.issuperset(subset):
                self.assertEqual(groups, ["checks-lint"])
            parity = {"wasm:demo", "wasm:compare-checker", "wasm:compare-cell"}.intersection(subset)
            if "wasm:target" in subset and parity:
                self.assertIn("wasm:target", plan.targets("checks-lint"))
                self.assertTrue(parity.issubset(set(subset) - set(plan.targets("checks-lint"))))
            cell = {"wasm:demo", "wasm:compare-cell"}.intersection(subset)
            if "authoring:dev-host" in subset:
                split = False
            else:
                split = bool(cell and "wasm:compare-checker" in subset) or (
                    "wasm:demo" in subset and bool({"scripts:clients", "authoring:suite"}.intersection(subset)))
            self.assertEqual("checks-cell" in groups, split)
            if split:
                self.assertEqual(set(plan.targets("checks-cell")), cell)
                self.assertIn("checks-runtime", groups)
            if subset == members:
                self.assertEqual(groups, ["checks-runtime", "checks-lint"])
        full = affected.Plan(tasks, self.projects, None, None, root=self.root)
        self.assertEqual(full.groups(split_checks=True), full.groups())

    def test_ready_pr_reuses_only_required_suite_typechecks(self):
        for required in ("true", "false", ""):
            for mask in range(8):
                tasks = {project: entries.copy() for project, entries in TASKS.items()}
                tasks["scripts"]["core-checks"] = task("authoring:typecheck", "sdk:test")
                tasks["scripts"]["checks"] = task("authoring:suite", "wasm:target")
                tasks["authoring"] = {
                    "suite": task("authoring:prepare") if mask & 2 else task(),
                    "prepare": task("authoring:typecheck") if mask & 4 else task(),
                    "typecheck": task("authoring:lint-effect"),
                }
                changed = {"authoring:typecheck", "sdk:test", "wasm:target"}
                if mask & 1:
                    changed.add("authoring:suite")
                plan = affected.Plan(tasks, self.projects, changed, set(), root=self.root)
                with mock.patch.dict(os.environ, NORN_PR_TESTS_REQUIRED=required, GITHUB_SHA="head", NORN_CI_BASE="base"):
                    for split in (False, True):
                        groups = plan.groups(split_checks=split)
                        selected = json.loads(affected.worker_plan(plan, groups))["targets"]
                        self.assertIn("sdk:test", selected["core"])
                        self.assertEqual("authoring:typecheck" in selected["core"], required != "true" or mask != 7)
                        if mask & 1:
                            self.assertIn("authoring:suite", selected["checks-runtime" if split else "checks"])

    def test_a_task_without_file_inputs_always_runs(self):
        tasks = {**TASKS, "sdk": {"test": task(files=False)}}
        plan = affected.Plan(tasks, self.projects, set(), set(), root=self.root)
        self.assertIn("sdk:test", plan.targets("core"))

    def test_an_unknown_group_is_refused(self):
        with self.assertRaises(SystemExit):
            self.plan([], []).targets("everything")

    def test_cargo_args_exclude_every_unselected_package(self):
        (self.root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/base", "crates/mid", "crates/leaf", "crates/tester"]\n')
        self.assertEqual(affected.cargo_args("", self.root), ["--workspace"])
        self.assertEqual(affected.cargo_args("pkg-mid pkg-leaf", self.root),
                         ["--workspace", "--exclude", "pkg-base", "--exclude", "pkg-tester"])
        with self.assertRaises(SystemExit):
            affected.cargo_args("none", self.root)

    def test_cargo_args_shards_partition_workspace_packages(self):
        for name in ("norn-cell", "norn-checker", "norn-ir", "norn-api"):
            (self.root / "crates" / name).mkdir(parents=True)
            (self.root / "crates" / name / "Cargo.toml").write_text(f'[package]\nname = "{name}"\n')
        (self.root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/norn-api", "crates/norn-cell", "crates/norn-checker", "crates/norn-ir"]\n'
        )
        self.assertEqual(
            affected.cargo_args("", self.root, shard="shard-1"),
            ["--workspace", "--exclude", "norn-api"],
        )
        self.assertEqual(
            affected.cargo_args("", self.root, shard="shard-2"),
            ["--workspace", "--exclude", "norn-cell", "--exclude", "norn-checker", "--exclude", "norn-ir"],
        )
        self.assertEqual(affected.cargo_args("norn-api", self.root, shard="shard-1"), [])
        self.assertEqual(
            affected.cargo_args("norn-api", self.root, shard="shard-2"),
            ["--workspace", "--exclude", "norn-cell", "--exclude", "norn-checker", "--exclude", "norn-ir"],
        )
        self.assertEqual(
            affected.cargo_args("norn-cell", self.root, shard="shard-1"),
            ["--workspace", "--exclude", "norn-api", "--exclude", "norn-checker", "--exclude", "norn-ir"],
        )
        self.assertEqual(affected.cargo_args("norn-cell", self.root, shard="shard-2"), [])
        packages = affected.workspace_packages(self.root)
        for mask in range(1 << len(packages)):
            selected = [pkg for i, pkg in enumerate(packages) if mask & (1 << i)]
            plan = self.plan(["rust:tests-1", "rust:tests-2", "rust:features"], [])
            with mock.patch.object(plan, "crates", return_value=selected):
                for index in (1, 2):
                    args = selected and affected.cargo_args(" ".join(selected), self.root, f"shard-{index}")
                    targets = plan.targets(f"native-{index}")
                    self.assertEqual(f"rust:tests-{index}" in targets, bool(args), selected)
                    if index == 2:
                        self.assertIn("rust:features", targets)

    def test_is_docs_only_accepts_markdown_docs_and_rejects_code_or_ci_files(self):
        self.assertTrue(affected.is_docs_only(["README.md"]))
        self.assertTrue(affected.is_docs_only(["README.md", "docs/guide.md", "docs/nested/overview.md"]))
        self.assertTrue(affected.is_docs_only(["crates/norn-ir/README.md"]))
        self.assertFalse(affected.is_docs_only([]))
        for non_doc in (
            "crates/norn-ir/src/lib.rs",
            "packages/norn-sdk/src/index.ts",
            ".github/workflows/ci.yml",
            "moon.yml",
            "package.json",
            "scripts/ci/guard-suite.sh",
            "Cargo.toml",
            "crates/norn-skeleton-guard/README.md",
            "scripts/README.md",
            ".github/PULL_REQUEST_TEMPLATE.md",
            ".moon/README.md",
        ):
            with self.subTest(non_doc=non_doc):
                self.assertFalse(affected.is_docs_only(["README.md", non_doc]))

    def test_docs_only_respects_scope_and_git_diff(self):
        repo = self.root / "git-repo"
        repo.mkdir()
        git_env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        }
        subprocess.run(["git", "init", "-q"], cwd=repo, env=git_env, check=True)
        (repo / "README.md").write_text("# Base\n", encoding="utf-8")
        subprocess.run(["git", "add", "README.md"], cwd=repo, env=git_env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "base"], cwd=repo, env=git_env, check=True)
        base = subprocess.run(["git", "rev-parse", "HEAD"], cwd=repo, env=git_env, check=True,
                              stdout=subprocess.PIPE, text=True).stdout.strip()

        (repo / "docs").mkdir()
        (repo / "docs" / "intro.md").write_text("# Intro\n", encoding="utf-8")
        subprocess.run(["git", "add", "docs/intro.md"], cwd=repo, env=git_env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "docs"], cwd=repo, env=git_env, check=True)

        with mock.patch.dict(os.environ, {"NORN_CI_SCOPE": "full", "NORN_CI_BASE": base}, clear=False):
            self.assertFalse(affected.docs_only(repo))
        with mock.patch.dict(os.environ, {"NORN_CI_SCOPE": "affected", "NORN_CI_BASE": base}, clear=False):
            self.assertTrue(affected.docs_only(repo))

        (repo / "lib.rs").write_text("pub fn x() {}\n", encoding="utf-8")
        subprocess.run(["git", "add", "lib.rs"], cwd=repo, env=git_env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "code"], cwd=repo, env=git_env, check=True)
        with mock.patch.dict(os.environ, {"NORN_CI_SCOPE": "affected", "NORN_CI_BASE": base}, clear=False):
            self.assertFalse(affected.docs_only(repo))

    def test_task_times_surfaces_only_allowlisted_stale_proof_artifacts(self):
        readme = (affected.REPO / affected.STALE_PROOF_README).read_text(encoding="utf-8")
        self.assertIn("### Fresh bounded capture", readme)
        driver = (affected.REPO / "crates/norn-checker/src/obligations/quint/driver.rs").read_text(encoding="utf-8")
        self.assertIn("fn recorded_guarantees_match_bound_results()", driver)
        self.assertIn("stale artifacts {changed:?}, rerun the bounded backend and bind fresh evidence", driver)
        doc = json.loads((affected.REPO / "fixtures/demo/guarantees/constitution.original.guarantees.json").read_text())
        closure = json.loads(next(g["evidence"]["challengeJson"] for g in doc["goals"] if g.get("evidence")))["closure"]
        self.assertEqual(set(closure), affected.STALE_PROOF_ARTIFACTS)

        suite, test = affected.STALE_PROOF_SUITE, affected.STALE_PROOF_TEST
        stale_msg = (
            'original goal 0: stale artifacts {"constitution.Melt.entity", "core.units"}, '
            "rerun the bounded backend and bind fresh evidence"
        )
        stale_xml = (
            f'<testsuites><testsuite name="{suite}"><testcase name="{test}">'
            f'<failure message="{stale_msg.replace(chr(34), "&quot;")}"/>'
            "</testcase></testsuite></testsuites>"
        ).encode()
        stderr_xml = (
            f'<testsuites><testsuite name="{suite}"><testcase name="{test}">'
            '<failure type="test failure"/>'
            '<system-err>mutant goal 2: stale artifacts {"constitution.fine_mass.law"}, '
            "rerun the bounded backend and bind fresh evidence</system-err>"
            "</testcase></testsuite></testsuites>"
        ).encode()
        mixed_xml = (
            f'<testsuites><testsuite name="{suite}"><testcase name="{test}">'
            '<failure>original goal 1: stale artifacts {"core.units", "unknown.artifact", "../secret"}, '
            "rerun the bounded backend and bind fresh evidence</failure>"
            "</testcase></testsuite></testsuites>"
        ).encode()

        def wrap(body: str, *, s: str = suite, t: str = test) -> bytes:
            return f'<testsuites><testsuite name="{s}"><testcase name="{t}">{body}</testcase></testsuite></testsuites>'.encode()

        def write_report(target: str, status: str, *, duration: dict | None = None) -> Path:
            report = self.root / ".moon/cache/runReport.json"
            report.parent.mkdir(parents=True, exist_ok=True)
            action = {"node": {"action": "run-task", "params": {"target": target}}, "status": status,
                      **({"duration": duration} if duration is not None else {})}
            report.write_text(json.dumps({"duration": {"secs": 12}, "actions": [action]}))
            return report

        cases = (
            ("stale_message", "rust:tests-1", "failed", {"secs": 12}, stale_xml, ["constitution.Melt.entity", "core.units"]),
            ("stale_stderr_abort", "rust:tests-1", "failed-and-abort", None, stderr_xml, ["constitution.fine_mass.law"]),
            ("mixed_unknown_filtered", "rust:tests-1", "failed", {"secs": 12}, mixed_xml, ["core.units"]),
            ("tests_1_passed", "rust:tests-1", "passed", {"secs": 12}, stale_xml, []),
            ("tests_1_cached", "rust:tests-1", "cached", {"secs": 1}, stale_xml, []),
            ("tests_2_failed", "rust:tests-2", "failed", {"secs": 12}, stale_xml, []),
            ("testcase_passed", "rust:tests-1", "failed", {"secs": 12}, wrap(f"<system-out>{stale_msg}</system-out>"), []),
            ("testcase_skipped", "rust:tests-1", "failed", {"secs": 12}, wrap(f'<skipped message="{stale_msg.replace(chr(34), "&quot;")}"/>'), []),
            ("wrong_suite", "rust:tests-1", "failed", {"secs": 12}, wrap(f"<failure>{stale_msg}</failure>", s="norn-checker::suites"), []),
            ("wrong_test", "rust:tests-1", "failed", {"secs": 12}, wrap(f"<failure>{stale_msg}</failure>", t="obligations::quint::driver::tests::other"), []),
            ("unrelated_assert", "rust:tests-1", "failed", {"secs": 12}, wrap('<failure>assertion `left == right` failed\n left: String("a")\n right: "b"</failure>'), []),
            ("exact_bytes_no_guess", "rust:tests-1", "failed", {"secs": 12}, wrap("<failure>original goal 0: exact challenge bytes changed</failure>"), []),
            ("incomplete_msg", "rust:tests-1", "failed", {"secs": 12}, wrap('<failure>original goal 0: stale artifacts {"core.units"}</failure>'), []),
            ("unknown_only", "rust:tests-1", "failed", {"secs": 12}, wrap('<failure>original goal 0: stale artifacts {"unknown.artifact"}, rerun the bounded backend and bind fresh evidence</failure>'), []),
            ("malformed_xml", "rust:tests-1", "failed", {"secs": 12}, b"<testsuites><testsuite", []),
            ("wrong_root", "rust:tests-1", "failed", {"secs": 12}, f'<testsuite name="{suite}"><testcase name="{test}"><failure>{stale_msg}</failure></testcase></testsuite>'.encode(), []),
            ("namespaced_xml", "rust:tests-1", "failed", {"secs": 12}, f'<testsuites xmlns="urn:x"><testsuite name="{suite}"><testcase name="{test}"><failure>{stale_msg}</failure></testcase></testsuite></testsuites>'.encode(), []),
            ("doctype_rejected", "rust:tests-1", "failed", {"secs": 12}, b"<!DOCTYPE testsuites>" + stale_xml, []),
            ("nul_rejected", "rust:tests-1", "failed", {"secs": 12}, b"\x00" + stale_xml, []),
            ("missing_junit", "rust:tests-1", "failed", {"secs": 12}, None, []),
        )
        clean_env = {k: v for k, v in os.environ.items() if k not in {
            "CARGO_TARGET_DIR", "NORN_CI_MBX_REPORTS", "GITHUB_SERVER_URL", "GITHUB_REPOSITORY", "GITHUB_SHA",
        }}
        junit = self.root / "target/nextest/ci-rest-1/junit.xml"
        junit.parent.mkdir(parents=True, exist_ok=True)
        with mock.patch.dict(os.environ, clean_env, clear=True):
            for label, target, status, duration, payload, expected in cases:
                with self.subTest(case=label):
                    report = write_report(target, status, duration=duration)
                    if payload is None:
                        junit.unlink(missing_ok=True)
                    else:
                        junit.write_bytes(payload)
                    summary = affected.task_times(report)
                    if expected:
                        self.assertIn("Stale constitution proof artifacts", summary)
                        self.assertIn(f"({affected.STALE_PROOF_README}#{affected.STALE_PROOF_ANCHOR})", summary)
                        self.assertIn("Fresh bounded capture", summary)
                        for artifact in expected:
                            self.assertIn(f"`{artifact}`", summary)
                        for forbidden in ("unknown.artifact", "../secret", "norn-proof-quint", "cargo build", "cargo test"):
                            self.assertNotIn(forbidden, summary)
                    else:
                        self.assertNotIn("Stale constitution proof artifacts", summary)
                        self.assertNotIn("Fresh bounded capture", summary)

            junit.write_bytes(stale_xml)
            report = write_report("rust:tests-1", "failed", duration={"secs": 12})
            with mock.patch.object(affected, "MAX_JUNIT_BYTES", 64):
                self.assertNotIn("Stale constitution proof artifacts", affected.task_times(report))
            link = self.root / "symlink.xml"
            link.symlink_to(junit)
            self.assertEqual(affected.stale_proof_artifacts(link), [])

        gh_env = {
            **clean_env,
            "CARGO_TARGET_DIR": "alt-target",
            "GITHUB_SERVER_URL": "https://github.com",
            "GITHUB_REPOSITORY": "norn-org/norn",
            "GITHUB_SHA": "a" * 40,
        }
        alt_junit = self.root / "alt-target/nextest/ci-rest-1/junit.xml"
        alt_junit.parent.mkdir(parents=True, exist_ok=True)
        alt_junit.write_bytes(stderr_xml)
        with mock.patch.dict(os.environ, gh_env, clear=True):
            summary = affected.task_times(report)
            self.assertIn("`constitution.fine_mass.law`", summary)
            self.assertIn(f"https://github.com/norn-org/norn/blob/{'a' * 40}/{affected.STALE_PROOF_README}#{affected.STALE_PROOF_ANCHOR}", summary)
            with mock.patch.object(affected, "REPO", self.root), mock.patch("sys.stdout", new=io.StringIO()) as out:
                self.assertEqual(affected.main(["task-times"]), 0)
            self.assertIn("`constitution.fine_mass.law`", out.getvalue())


class WorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        workflow = affected.REPO / ".github/workflows/ci.yml"
        cls.jobs = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]

    def test_norn_style_toolchain(self):
        policy = tomllib.loads((affected.REPO / "NORN_STYLE.toml").read_text())
        version = policy["toolchain"]
        self.assertRegex(version, r"^[0-9]+\.[0-9]+\.[0-9]+$")
        for job in ("core", "test", "verus"):
            suffix = "-x86_64-unknown-linux-gnu" if job == "verus" else ""
            self.assertEqual(self.jobs[job]["env"]["RUSTUP_TOOLCHAIN"], version + suffix, job)

    def test_test_matrix_uses_only_planned_runner_groups(self):
        task = self.jobs["test"]["strategy"]["matrix"]["task"]
        self.assertEqual(task, "${{ fromJSON(needs.plan.outputs.groups) }}")
        cache_tasks = self.jobs["cache"]["strategy"]["matrix"]["task"]
        self.assertTrue({"core", *affected.GROUPS}.issubset(cache_tasks))

    def test_native_2_runs_tests_2_features_and_rivet_in_parallel(self):
        nightly = affected.REPO / ".github/workflows/nightly.yml"
        jobs = yaml.safe_load(nightly.read_text(encoding="utf-8"))["jobs"]
        self.assertIn("native-2", jobs["group"]["strategy"]["matrix"]["task"])
        rust_tasks = yaml.safe_load((affected.REPO / "moon.yml").read_text(encoding="utf-8"))["tasks"]
        self.assertEqual(rust_tasks["tests-2"]["command"], "bash scripts/ci/rust-nextest.sh shard-2")
        self.assertEqual(rust_tasks["tests-2"]["deps"], ["~:refresh", "authoring:install"])
        self.assertEqual(rust_tasks["features"]["deps"], ["~:refresh"])
        for task_name in ("features", "clippy", "doc", "doctest"):
            self.assertEqual(rust_tasks[task_name]["env"]["CARGO_BUILD_JOBS"], "${NORN_CI_AUX_JOBS:-8}")
        self.assertEqual(rust_tasks["native"]["deps"], ["~:refresh"])
        self.assertIn("-p norn-cli --bin norn -p norn-cell-do --bin norn-dev-host", rust_tasks["native"]["script"])
        rivet_tasks = yaml.safe_load((affected.REPO / "crates/norn-cell-rivet/moon.yml").read_text(encoding="utf-8"))["tasks"]
        self.assertEqual(rivet_tasks["check"]["env"]["CARGO_BUILD_JOBS"], "${NORN_CI_AUX_JOBS:-8}")
        scripts_tasks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text(encoding="utf-8"))["tasks"]
        native_2 = scripts_tasks["native-2"]
        self.assertEqual(native_2["deps"], ["rust:tests-2", "rivet-rust:check", "rust:features"])
        self.assertTrue(native_2["options"]["runDepsInParallel"])
        worker = self.jobs["test"]
        steps = {step.get("id"): step for step in worker["steps"]}
        self.assertGreaterEqual(worker["strategy"]["max-parallel"], 6)
        self.assertIn("matrix.task == 'checks-runtime' && 'checks'", worker["env"]["NORN_CACHE_GROUP"])
        self.assertIn("(matrix.task == 'native-tests' || matrix.task == 'native-aux') && 'native-2'",
                      worker["env"]["NORN_CACHE_GROUP"])
        self.assertIn("matrix.task == 'native-aux'", steps["native-gate"]["if"])
        self.assertIn("$NORN_CI_TASK == native-tests", steps["tasks"]["run"])
        self.assertIn("matrix.task == 'native-tests'", steps["contract"]["if"])

    def test_full_core_scans_before_parallel_guards_and_checks(self):
        tasks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text())["tasks"]
        self.assertEqual(tasks["core"]["deps"], ["~:secrets", "~:core-parallel"])
        self.assertFalse(tasks["core"]["options"]["runDepsInParallel"])
        parallel = tasks["core-parallel"]
        self.assertEqual(parallel["deps"], ["~:guards", "~:core-checks"])
        self.assertTrue(parallel["options"]["runDepsInParallel"])
        self.assertFalse(tasks["secrets"]["options"]["cache"])

    def test_core_and_matrix_depend_on_plan(self):
        test = self.jobs["test"]
        self.assertEqual(self.jobs["core"]["needs"], ["plan"])
        self.assertEqual(test["needs"], ["plan"])
        self.assertEqual(self.jobs["spock"]["needs"], ["plan"])
        self.assertEqual(self.jobs["spock"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(self.jobs["cache"]["needs"], ["plan", "core", "test", "verus", "spock"])
        self.assertNotIn("always()", self.jobs["cache"]["if"])
        self.assertIn("!cancelled()", self.jobs["cache"]["if"])
        self.assertIn("needs.verus.result == 'success'", self.jobs["cache"]["if"])
        self.assertIn("needs.spock.result == 'success'", self.jobs["cache"]["if"])
        self.assertEqual(self.jobs["ci"]["needs"], ["plan", "core", "test", "verus", "spock"])
        self.assertIn("needs.plan.result == 'success'", test["if"])
        self.assertIn("needs.plan.outputs.groups != '[]'", test["if"])
        self.assertNotIn("always()", test["if"])
        self.assertIn("matrix.task != 'checks-lint'", test["runs-on"])
        self.assertEqual(test["env"]["CARGO_PROFILE_WASM_CELL_CODEGEN_UNITS"], "16")
        for job_name in ("core", "test"):
            upload = next(step for step in self.jobs[job_name]["steps"] if step.get("name") == "Hand the Moon task cache to the cache job")
            self.assertEqual(upload["with"]["retention-days"], 7)
        nightly = yaml.safe_load((affected.REPO / ".github/workflows/nightly.yml").read_text(encoding="utf-8"))["jobs"]
        for job_name in ("group", "deep-property-dst", "mutants-kernel-authz"):
            self.assertIn("vars.NORN_NIGHTLY_RUNNER", nightly[job_name]["runs-on"])
            self.assertNotIn("vars.NORN_MAIN_RUNNER", nightly[job_name]["runs-on"])
        rust_tasks = yaml.safe_load((affected.REPO / "moon.yml").read_text(encoding="utf-8"))["tasks"]
        feature_inputs = rust_tasks["features"]["inputs"]
        self.assertIn("$NORN_FEATURES_KEY", feature_inputs)
        self.assertNotIn("$NORN_CI_BASE", feature_inputs)
        self.assertNotIn("$GITHUB_EVENT_NAME", feature_inputs)

    def test_pr_runner_requires_all_trust_checks(self):
        routing = self.jobs["test"]["runs-on"]
        override = "vars.NORN_PR_RUNNER"
        self.assertTrue(routing.endswith(override + " || 'ubuntu-24.04' }}"))
        pr = routing.split("|| vars.NORN_PR_RUNNER != '' && ")[1].split(override)[0]
        self.assertNotIn(" || ", pr.replace("vars.NORN_FAST_RUNNER_USERS || '[]'", "users"))
        self.assertIn("github.event_name == 'pull_request'", pr)
        self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", pr)
        for actor in ("github.event.pull_request.user.login", "github.actor", "github.triggering_actor"):
            self.assertIn(f"contains(fromJSON(vars.NORN_FAST_RUNNER_USERS || '[]'), {actor})", pr)

    def test_lint_cache_restores_only_the_current_lint_result(self):
        cache_steps = self.jobs["cache"]["steps"]
        select = next(step for step in cache_steps if step.get("id") == "subsets")
        self.assertIn("matrix.task == 'checks'", select["if"])
        self.assertIn("-lint-", cache_steps[-3]["with"]["key"])
        self.assertIn("-cell-", cache_steps[-1]["with"]["key"])
        self.assertIn("matrix.task == 'checks-cell' && 'cell'", self.jobs["test"]["env"]["NORN_CACHE_GROUP"])
        restore = next(step for step in self.jobs["test"]["steps"] if step.get("name") == "Restore Moon task cache")
        self.assertIn("matrix.task == 'checks-cell' && format('moon-2.6.8-{0}-checks-'", restore["with"]["restore-keys"])
        wasm = yaml.safe_load((affected.REPO / "crates/norn-checker-wasm/moon.yml").read_text())["tasks"]
        for target in affected.ARCHIVE_SUBSETS["cell"]:
            for dep in wasm[target.split(":")[1]]["deps"]:
                if dep != "rust:refresh":
                    self.assertIn(dep.replace("~:", "wasm:"), affected.ARCHIVE_SUBSETS["cell"])
        self.assertIn("matrix.task == 'checks-lint' && 'lint'", self.jobs["test"]["env"]["NORN_CACHE_GROUP"])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "workspace"
            cache = root / ".moon/cache"
            cache.mkdir(parents=True)
            (root / ".moon/workspace.yml").write_text("projects: {rust: rust, wasm: wasm}\n")
            (root / "rust").mkdir()
            (root / "wasm").mkdir()
            (root / "wasm/moon.yml").write_text("tasks:\n  demo-build: {command: echo demo}\n")
            (root / "scripts/ci").mkdir(parents=True)
            shutil.copyfile(affected.REPO / "scripts/ci/affected.py", root / "scripts/ci/affected.py")
            (root / "rust/moon.yml").write_text(
                "tasks:\n  clippy: {command: echo lint}\n  native: {command: echo binary}\n")
            env = dict(PATH=os.environ["PATH"], HOME=tmp, RUNNER_TEMP=tmp, MOON_CACHE="read-write",
                       GITHUB_OUTPUT=str(root / "output"))
            for command in (["git", "init", "-q", "-b", "main"], ["git", "add", "."],
                            ["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", "commit", "-qm", "base"],
                            ["moon", "run", "rust:clippy", "rust:native", "wasm:demo-build"]):
                subprocess.run(command, cwd=root, env=env, check=True, stdout=subprocess.PIPE)
            archives = affected.task_archives(cache, subset="lint")
            self.assertEqual(len(archives), 1)
            current = affected.task_archives(cache)
            self.assertEqual(len(current), 3)
            cell = affected.task_archives(cache, subset="cell")
            self.assertEqual(len(cell), 1)
            stale = "a" * 64 + ".tar.gz"
            shutil.copyfile(cache / "outputs" / current[0], cache / "outputs" / stale)
            pack = next(step for step in self.jobs["test"]["steps"] if step.get("name", "").startswith("Pack the Moon"))
            manifest = Path(tmp) / "moon-cache/lint-archives"
            bundle = manifest.with_name("cache.tar")
            corrupt = cache / "states/rust/other/lastRun.json"
            corrupt.parent.mkdir()
            for outcome, damaged in (("failure", False), ("success", True), ("success", False)):
                if damaged:
                    corrupt.write_text("{")
                else:
                    corrupt.unlink(missing_ok=True)
                expected = current if outcome == "success" and not damaged else [*current, stale]
                subprocess.run(["bash", "-c", pack["run"]], cwd=root, check=True, stdout=subprocess.PIPE,
                               env=dict(env, NORN_CI_TASK="checks", NORN_CI_TOOLCHAIN="abc", TASK_RESULT=outcome))
                files = subprocess.check_output(["tar", "-tf", bundle], text=True).splitlines()
                self.assertCountEqual([Path(f).name for f in files if f.endswith(".tar.gz")], expected)
                self.assertEqual(manifest.read_text().splitlines(), archives)
            shutil.rmtree(cache)
            subprocess.run(["tar", "-xf", bundle], cwd=root, check=True)
            subprocess.run(["moon", "run", "rust:clippy", "rust:native"], cwd=root,
                           env=dict(env, MOON_CACHE="read"), check=True, stdout=subprocess.PIPE)
            self.assertIn("2/2 tasks cached", affected.task_times(cache / "runReport.json"))
            subprocess.run(["bash", "-c", select["run"]], cwd=root, env=env, check=True)
            self.assertEqual([path.name for path in (cache / "outputs").iterdir()], archives)
            self.assertEqual((root / "output").read_text().splitlines(), ["lint=true", "cell=true"])
            subprocess.run(["bash", "-c", cache_steps[-2]["run"]], cwd=root, env=env, check=True)
            self.assertEqual([path.name for path in (cache / "outputs").iterdir()], cell)
            for target, name, data in (
                ("wasm:demo-build", cell[0], (cache / "outputs" / cell[0]).read_bytes()),
                ("rust:clippy", archives[0], (cache / "lint" / archives[0]).read_bytes()),
            ):
                shutil.rmtree(cache)
                (cache / "outputs").mkdir(parents=True)
                (cache / "outputs" / name).write_bytes(data)
                subprocess.run(["moon", "run", target, "rust:native"], cwd=root,
                               env=dict(env, MOON_CACHE="read"), check=True, stdout=subprocess.PIPE)
                report = affected.task_times(cache / "runReport.json")
                self.assertIn("1/2 tasks cached", report)
                self.assertRegex(report, rf"\| `{target}` \| \d+ \| cached \|")

    def test_staging_writer_and_promoted_main_skip_preserve_coverage_and_caches(self):
        workflow = yaml.safe_load((affected.REPO / ".github/workflows/ci.yml").read_text(encoding="utf-8"))
        triggers = workflow[True]
        self.assertEqual(triggers["push"]["branches"], ["main", "staging"])
        self.assertEqual(workflow["concurrency"]["cancel-in-progress"], "${{ github.event_name == 'pull_request' }}")
        plan_outputs = self.jobs["plan"]["outputs"]
        for output_name in ("base_sha", "is_writer", "promoted_run_id"):
            self.assertIn(output_name, plan_outputs)
        plan_run = next(step["run"] for step in self.jobs["plan"]["steps"] if step.get("id") == "plan")
        self.assertNotIn("--jq --arg", plan_run)
        self.assertIn("jq -r --arg sha", plan_run)
        for job_name in ("core", "test", "verus"):
            self.assertEqual(self.jobs[job_name]["needs"], ["plan"])
            self.assertEqual(self.jobs[job_name]["env"]["NORN_CI_BASE"], "${{ needs.plan.outputs.base_sha }}")
        for job_name in ("core", "test"):
            self.assertNotIn("refs/heads/main", yaml.safe_dump(self.jobs[job_name]))
        self.assertIn("needs.plan.outputs.is_writer == 'true'", self.jobs["test"]["environment"])
        self.assertIn("needs.plan.outputs.promoted_run_id == ''", self.jobs["core"]["if"])
        self.assertIn("needs.plan.outputs.promoted_run_id == ''", self.jobs["verus"]["if"])
        download = self.jobs["cache"]["steps"][0]
        self.assertEqual(download["with"]["run-id"], "${{ needs.plan.outputs.promoted_run_id || github.run_id }}")
        self.assertIn("needs.plan.outputs.promoted_run_id != ''", self.jobs["cache"]["if"])
        name_gate = yaml.safe_load((affected.REPO / ".github/workflows/name-gate.yml").read_text(encoding="utf-8"))
        ng_triggers = name_gate[True]
        self.assertEqual(ng_triggers["push"]["branches"], ["staging"])
        self.assertIn("merge_group", ng_triggers)
        self.assertIn("github.ref == 'refs/heads/staging'", name_gate["jobs"]["pull-request"]["if"])
        self.assertEqual(name_gate["jobs"]["discussion"]["if"], "${{ github.event_name == 'issues' }}")

    def test_features_key_derives_stable_cache_key(self):
        for mode, crates, expected in (
            ("full", "", "canonical=true,datafusion=true"),
            ("full", "none", "canonical=false,datafusion=false"),
            ("pr", "norn-ir", "canonical=false,datafusion=false"),
            ("pr", "norn-olap-datafusion", "canonical=false,datafusion=true"),
        ):
            env = {
                "PATH": os.environ["PATH"],
                "NORN_CI_FEATURES_MODE": mode,
                "NORN_CI_CRATES": crates,
            }
            out = subprocess.check_output(["bash", "scripts/ci/features.sh", "--key"],
                                          cwd=affected.REPO, env=env, text=True).strip()
            self.assertEqual(out, expected)

    def test_rust_setup_keeps_cleanup_hosted_and_propagates_failures(self):
        script = next(step["run"] for step in self.jobs["test"]["steps"] if step.get("name", "").startswith("Install Rust while"))
        with tempfile.TemporaryDirectory() as tmp:
            for name, body in (("sudo", 'echo "$*" >> cleaned; exit "$CLEAN_STATUS"'),
                               ("rustup", 'echo "$*" >> installed; exit "$INSTALL_STATUS"')):
                stub = Path(tmp) / name
                stub.write_text("#!/bin/sh\n" + body + "\n")
                stub.chmod(0o755)
            for runner, clean, install in (("self-hosted", 0, 0), ("github-hosted", 19, 0), ("github-hosted", 0, 17)):
                env = dict(PATH=tmp, RUNNER_ENVIRONMENT=runner, CLEAN_STATUS=str(clean),
                           INSTALL_STATUS=str(install), RUSTUP_TOOLCHAIN="1.100.0")
                result = subprocess.run(["/bin/bash", "-c", "df() { :; }\n" + script], cwd=tmp, env=env)
                self.assertEqual(result.returncode, clean or install)
                self.assertEqual((Path(tmp) / "cleaned").exists(), runner == "github-hosted")
            self.assertEqual((Path(tmp) / "installed").read_text().count("--target wasm32-unknown-unknown"), 3)

    def test_core_caches_the_guard_target(self):
        cache_paths = {
            path.strip()
            for step in self.jobs["core"]["steps"]
            if step.get("uses", "").split("@")[0] in {"actions/cache", "actions/cache/restore"}
            for path in step.get("with", {}).get("path", "").splitlines()
        }
        self.assertIn("crates/norn-skeleton-guard/target", cache_paths)
        self.assertIn("~/.cargo/registry/cache", cache_paths)

    def test_only_main_shares_portable_guard_facts_for_the_exact_scanner(self):
        steps = self.jobs["core"]["steps"]
        restore = next(step for step in steps if step.get("id") == "guard-facts")
        self.assertIn("matrix.part != 'checks'", restore["if"])
        self.assertEqual(restore["with"]["key"], "facts-${{ steps.guard-cache.outputs.cache-primary-key }}")
        self.assertNotIn("restore-keys", restore["with"])
        self.assertEqual(set(restore["with"]["path"].splitlines()), {
            ".git/norn-guard-cache/v4/" + name for name in ("source", "route-source", "gate-length-v1", "ir", "other")})
        save = next(step for step in steps if step.get("with", {}).get("key") == "${{ steps.guard-facts.outputs.cache-primary-key }}")
        self.assertEqual(save["with"]["path"], restore["with"]["path"])
        for condition in ("needs.plan.outputs.is_writer == 'true'", "steps.gate.outcome == 'success'"):
            self.assertIn(condition, save["if"])

    def test_docs_only_fast_path_skips_heavy_core_steps(self):
        self.assertEqual(self.jobs["plan"]["outputs"]["docs_only"], "${{ steps.plan.outputs.docs_only }}")
        steps = self.jobs["core"]["steps"]
        skipped_names = {
            "Install the pinned Rust toolchain",
            "Install checksum-pinned Moon",
            "Fingerprint the native toolchain",
            "Restore Moon task cache",
            "Restore the skeleton guard build",
            "Run the core task group",
        }
        for step in steps:
            name = step.get("name", "")
            uses = step.get("uses", "").split("@")[0]
            if name in skipped_names or uses in {"oven-sh/setup-bun", "taiki-e/install-action"}:
                self.assertEqual(step.get("if"), "${{ needs.plan.outputs.docs_only != 'true' }}", name or uses)
        docs_steps = [step for step in steps if step.get("if") == "${{ needs.plan.outputs.docs_only == 'true' }}"]
        self.assertTrue(docs_steps)
        run_scripts = "\n".join(step.get("run", "") for step in docs_steps)
        self.assertIn("bash scripts/ci/secret-scan.sh", run_scripts)
        self.assertIn("--no-cargo", run_scripts)

    def test_docs_gate_requires_exact_source_and_toolchain_match(self):
        steps = self.jobs["core"]["steps"]
        restore = next(step for step in steps if step.get("id") == "docs-gate")
        config = restore["with"]
        self.assertNotIn("restore-keys", config)
        self.assertEqual(config["lookup-only"], "${{ needs.plan.outputs.is_writer == 'true' }}")
        self.assertEqual(config["path"], "crates/norn-skeleton-guard/target/release/norn-gate")
        for value in ("env.RUSTUP_TOOLCHAIN", "crates/norn-skeleton-guard/**", "!crates/norn-skeleton-guard/target/**"):
            self.assertIn(value, config["key"])
        save = next(step for step in steps if step.get("with", {}).get("key") == "${{ steps.docs-gate.outputs.cache-primary-key }}")
        self.assertEqual(save["with"]["path"], config["path"])
        for condition in ("needs.plan.outputs.is_writer == 'true'", "steps.gate.outcome == 'success'"):
            self.assertIn(condition, save["if"])
        docs = next(step for step in steps if step.get("name") == "Run docs-only checks")
        self.assertEqual(docs["env"]["DOCS_GATE_HIT"], "${{ steps.docs-gate.outputs.cache-hit }}")
        self.assertIn("if [[ $DOCS_GATE_HIT != true || ! -x $norn_guard ]]; then", docs["run"])

    def test_native_gate_reuses_only_an_exact_working_binary_and_preserves_failure(self):
        restore = next(step for step in self.jobs["test"]["steps"] if step.get("id") == "native-gate")
        docs = next(step for step in self.jobs["core"]["steps"] if step.get("id") == "docs-gate")
        self.assertEqual(restore["with"], {key: docs["with"][key] for key in ("path", "key")})
        for target in ("scripts:runnable-status", "rivet-rust:check"):
            self.assertIn(f"contains(needs.plan.outputs.selection, '{target}')", restore["if"])
        with tempfile.TemporaryDirectory() as tmp:
            gate = Path(tmp) / restore["with"]["path"]
            gate.parent.mkdir(parents=True)
            gate.write_text('#!/bin/sh\nif [ "$1" = --help ]; then exit "$PROBE"; fi\necho "$*"; exit 19\n')
            gate.chmod(0o755)
            cargo = Path(tmp) / "cargo"
            cargo.write_text('#!/bin/sh\necho "$*"\n')
            cargo.chmod(0o755)
            for hit, probe, status in (("true", "0", 19), ("true", "1", 0), ("false", "0", 0), ("", "0", 0)):
                result = subprocess.run(["bash", str(affected.REPO / "scripts/ci/task-env.sh"), "gate",
                                         "rivetkit-channel", "--require-lock"], cwd=tmp, capture_output=True, text=True,
                                        env=dict(PATH=tmp + os.pathsep + os.defpath, NORN_NATIVE_GATE_HIT=hit, PROBE=probe))
                self.assertEqual(result.returncode, status)
                self.assertEqual(result.stdout.startswith("run --locked --release"), status == 0)
                self.assertTrue(result.stdout.strip().endswith("rivetkit-channel --require-lock"))

    def test_client_checks_join_and_propagate_independent_failures(self):
        clients = (affected.REPO / "scripts/ci/clients.sh").read_text()
        script = """set -euo pipefail
upstream=$PWD
uv() { if [[ $1 == pip && $FAIL == install ]]; then return 17; fi; }
bash() { touch demo; if [[ $FAIL == demo ]]; then return 18; fi; }
""" + clients[clients.index("validate_spec() {"):]
        with tempfile.TemporaryDirectory() as tmp:
            validator = Path(tmp) / "openapi-venv/bin/python"
            validator.parent.mkdir(parents=True)
            validator.write_text('#!/bin/sh\ntouch validated\nif [ "$FAIL" = spec ]; then exit 19; fi\n')
            validator.chmod(0o755)
            for failure, code in (("install", 17), ("demo", 18), ("spec", 19), ("", 0)):
                result = subprocess.run(["bash", "-c", script], cwd=tmp, env=dict(FAIL=failure))
                self.assertEqual(result.returncode, code)
                (Path(tmp) / "demo").unlink()
                self.assertEqual((Path(tmp) / "validated").exists(), failure != "install")
                (Path(tmp) / "validated").unlink(missing_ok=True)

    def test_guard_branches_join_and_propagate_independent_failures(self):
        for file, task in (("moon.yml", "refresh"), ("scripts/moon.yml", "guard-suite")):
            config = yaml.safe_load((affected.REPO / file).read_text())["tasks"][task]
            self.assertEqual(config["options"]["priority"], "high")
        suite = (affected.REPO / "scripts/ci/guard-suite.sh").read_text()
        # Run the production branch launcher with no real downloads or Cargo.
        script = """set -euo pipefail
scope=$SCOPE
base_sha=base
head_sha=head
norn_guard=gate
guard=(--manifest-path guard.toml)
guard_target=(--target-dir guard-target)
ensure_tool() { :; }
cargo-public-api() { :; }
git() { if [[ $1 == merge-base ]]; then echo base; else echo "$CHANGES"; fi; }
record() { echo "$1" >> trace; if [[ $FAIL == "$1" ]]; then return 19; fi; }
rustup() { record rustup; }
gate() {
  if [[ $1 == check ]]; then [[ $* == "check --root $PWD --base base" ]] || return 23; fi
  if [[ $1 == report ]]; then [[ $* == "report --root $PWD --base base --tests" ]] || return 23; fi
  if [[ $1 == zen-dependency-tree ]]; then read -r ready < policy; fi
  record "$1"
}
replay_gate_failures() { record replay; }
cargo() {
  if [[ $1 == fetch ]]; then echo ready > rendezvous; fi
  if [[ $1 == build ]]; then read -r ready < rendezvous; fi
  if [[ $1 == deny && $2 == --locked && $3 == check ]]; then echo ready > policy; fi
  record "$1"
}
""" + suite[suite.index("prepare_guard() {"):]
        with tempfile.TemporaryDirectory() as tmp:
            trace = Path(tmp) / "trace"
            os.mkfifo(Path(tmp) / "rendezvous")
            os.mkfifo(Path(tmp) / "policy")
            prepare = ["build", "replay", "fetch"]
            reports = ["zen-dependency-tree", "moon-crates", "size-budget", "report"]
            checks = ["rustup", "public-api-boundary", "check", "test"]
            for failure in ("", *prepare, *reports, "deny", *checks):
                result = subprocess.run(["bash", "-c", script], cwd=tmp, capture_output=True, text=True,
                                        env=dict(SCOPE="full", FAIL=failure, CHANGES=""), timeout=10)
                self.assertEqual(result.returncode, 19 if failure else 0, (failure, result.stderr))
                calls = trace.read_text().splitlines()
                initial = [step for step in prepare if step != "replay" or failure != "build"]
                self.assertCountEqual(calls[:len(initial)], initial, failure)
                if failure in prepare:
                    self.assertCountEqual(calls, initial)
                else:
                    expected = reports[:reports.index(failure) + 1] if failure in reports else reports
                    self.assertEqual([call for call in calls if call in reports], expected)
                    self.assertIn("test", calls)
                    self.assertIn("rustup", calls)
                    self.assertEqual(calls.count("deny"), 1 if failure == "deny" else 2)
                    self.assertEqual("public-api-boundary" in calls, failure != "rustup")
                    self.assertEqual("check" in calls, failure not in [*reports, "deny"])
                trace.unlink()
            subprocess.run(["bash", "-c", script], cwd=tmp, env=dict(SCOPE="affected", FAIL="", CHANGES=""),
                           check=True, capture_output=True, timeout=10)
            self.assertCountEqual(trace.read_text().splitlines(), prepare + reports + ["deny", "deny", "check"])

    def test_guard_and_clippy_feedback_arrives_during_the_run(self):
        for path, task in (("moon.yml", "clippy"), ("crates/norn-skeleton-guard/moon.yml", "clippy"),
                           ("scripts/moon.yml", "guard-suite")):
            with self.subTest(path=path):
                config = yaml.safe_load((affected.REPO / path).read_text(encoding="utf-8"))["tasks"][task]
                self.assertEqual(config["options"]["outputStyle"], "stream")
                if path == "moon.yml":
                    self.assertIn("bash scripts/ci/task-env.sh clippy native ", config["script"])
                    self.assertIn("--keep-going", config["script"].split())
                    self.assertIn("--all-targets", config["script"].split())

    def test_moon_cache_keys_follow_production_inputs_across_edits(self):
        # Exercise Moon's glob semantics. Exclusions override explicit paths
        # even when the path is listed last or comes from another file group.
        def tasks(file):
            return yaml.safe_load((affected.REPO / file).read_text())["tasks"]
        wasm = tasks("crates/norn-checker-wasm/moon.yml")
        comparisons = {"compare-checker", "compare-cell"}
        fixture = {name: wasm[name] for name in ("checker", "cell", "checker-oracle", "cell-oracle", "demo", *comparisons)}
        rust = tasks("moon.yml")
        fixture["native"] = rust["native"]
        fixture["rivet"] = tasks("crates/norn-cell-rivet/moon.yml")["check"]
        scripts = tasks("scripts/moon.yml")
        consumers = {name: rust[name] for name in ("shared", "tests-1", "tests-2", "features", "clippy")}
        consumers.update({name: scripts[name] for name in ("clients", "runnable-status")})
        authoring = tasks("tools/norn-ts/moon.yml")
        fixture.update({"authoring": authoring["suite"], "dev-host": authoring["dev-host"]})
        consumers.update({name: authoring[name] for name in ("fixtures", "smoke")})
        fixture["cli-fixtures"] = tasks("crates/norn-cli/moon.yml")["fixture-inputs"]
        fixture["reference"] = tasks("tools/norn-ref/moon.yml")["check"]
        rust_fixture = set(fixture) - {"cli-fixtures", "reference"}
        fixture["registry-sources"] = tasks("crates/norn-checker/moon.yml")["fixture-inputs"]
        fixture["effect-declarations"] = tasks("crates/norn-authoring/moon.yml")["fixture-inputs"]
        source = {"authoring", "dev-host", "registry-sources", *consumers} - {"shared"}
        dependencies = source | {"cli-fixtures", "effect-declarations"}
        ts_source = source - {"runnable-status"}
        native_tests = {"clippy", "tests-1", "tests-2"}
        release_tests = native_tests | {"features", "runnable-status"}
        binary_users = native_tests | {"fixtures", "smoke", "clients"}
        cases = {
            "tools/norn-ts/bun.lock": dependencies,
            "tools/norn-ts/package.json": dependencies | {"demo"},
            "tools/norn-ts/tsconfig.json": source | {"demo"},
            "tools/norn-ts/src/v2/brand.ts": ts_source | {"demo"},
            "tools/norn-ts/src/v2/hooks.ts": ts_source | {"demo"},
            "tools/norn-ts/src/client/index.ts": ts_source | {"demo"},
            "crates/norn-cell-wasm/tests/parity/demo.ts": {"demo"},
            ".config/nextest.toml": {"shared", "tests-1", "tests-2", "features", "clippy", "runnable-status"},
            "fixtures/authoring_v2/treasury/treasury.ts": {
                "cli-fixtures", "authoring", "dev-host", "tests-1", "tests-2", "clippy", "features", "fixtures", "smoke"},
            "fixtures/authoring_v2/treasury/compiled.json": rust_fixture | {"reference"} | set(consumers),
            "fixtures/authoring_v2/sample/compiled.json": rust_fixture | {"reference"} | set(consumers),
            "tools/norn-ts/src/sample.ts": ts_source,
            "tools/norn-ts/src/cli.ts": ts_source - {"dev-host"},
            "tools/norn-ts/src/builder/fixtures/example.json": {"authoring", "dev-host", *consumers},
            "tools/norn-ts/test-policy.ts": set(),
            "tools/norn-ts/test/dev-harness.ts": {"authoring"},
            "tools/norn-ts/test/existing-cli-pins.json": {"authoring"},
            "tools/norn-ts/test/sample.test.ts": {"authoring"},
            "tools/norn-ts/profile/sample.json": {"native", "authoring", "dev-host", *consumers},
            "tools/norn-ts/fixtures/sample.ts": {"authoring", *consumers},
            "tools/norn-ts/corpus/sample.ts": {"authoring", *consumers},
            "scripts/ci/authoring.sh": {"authoring", "fixtures"},
            "scripts/ci/authoring-tests.sh": {"authoring", "dev-host", "smoke"},
            "scripts/ci/wasm-parity.sh": {"checker-oracle", "cell-oracle", "demo", *comparisons},
            "scripts/importers/erpnext_runtime.py": {"authoring", "dev-host", *consumers},
            "scripts/importers/erpnext-runtime.lock.json": {"authoring", "dev-host", *consumers},
            "crates/norn-cli/cli.contract.json": {"authoring", "dev-host", "clients", "tests-1", "tests-2", "clippy", "fixtures", "smoke"},
            "crates/norn-checker-wasm/tests/parity/parity.mjs": {"compare-checker"},
            "crates/norn-cell-wasm/tests/parity/parity.mjs": {"compare-cell"},
            "crates/norn-cell-do/tests/v2_dev_host.ts": {"dev-host"},
            "crates/norn-cli/src/main.rs": binary_users | {"native", "authoring", "dev-host"},
            "crates/norn-cell/tests/fixtures/engine-storage-v1.json": release_tests | {"rivet", "demo"},
            "crates/norn-cell/tests/suites.rs": release_tests | {"demo"},
            "crates/norn-testkit/src/lib.rs": release_tests | {"demo"},
            "crates/norn-checker-wasm/tests/parity/cases.json": native_tests | {"checker-oracle", "compare-checker"},
            "crates/norn-checker/tests/fixtures/v2/treasury.json": release_tests | {"demo", "demo-build", "checker-oracle", "compare-checker"},
            "crates/norn-checker/tests/v2_extension.rs": release_tests | {"demo", "demo-build"},
            "crates/norn-cell-wasm/tests/local_cell.rs": native_tests | {"features", "cell-oracle", "demo", "compare-cell"},
            "crates/norn-cell-do/tests/support/hosted.rs": native_tests | {"features", "demo"},
            "crates/norn-cell-wasm/src/lib.rs": (rust_fixture - {"checker", "checker-oracle", "compare-checker"}) | binary_users | {"features"},
            "crates/norn-checker-wasm/src/lib.rs": (rust_fixture - {"cell", "cell-oracle", "rivet", "demo", "compare-cell"}) | binary_users,
            "crates/norn-ir/src/lib.rs": rust_fixture | binary_users | release_tests,
            "NORN_WASM_OPT": {"checker", "cell", "demo", *comparisons, "authoring", "dev-host"},
            "NORN_PARITY_PROFILE": {"checker-oracle", "cell-oracle", "demo", *comparisons},
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "workspace"
            (root / ".moon/tasks").mkdir(parents=True)
            (root / ".moon/workspace.yml").write_text("projects: {rust: '.'}\n")
            shutil.copyfile(affected.REPO / ".moon/tasks/all.yml", root / ".moon/tasks/all.yml")
            probes = {name: dict(command=f"echo {name}", inputs=task["inputs"])
                      for name, task in {**fixture, **consumers}.items()}
            probes["demo-build"] = dict(command="echo build", inputs=wasm["demo-build"]["inputs"])
            for name in (
                "fixtures/authoring_v2/treasury/compiled.json", "fixtures/authoring_v2/sample/compiled.json",
                "tools/norn-ts/src/builder/fixtures/example.json", "tools/norn-ts/fixtures/sample.ts",
                "scripts/ci/wasm-parity.sh", "crates/norn-cell/tests/fixtures/engine-storage-v1.json",
                "crates/norn-cell/tests/suites.rs", "crates/norn-testkit/src/lib.rs", "crates/norn-ir/src/lib.rs",
                "crates/norn-cell-wasm/tests/local_cell.rs", "crates/norn-cell-do/tests/support/hosted.rs",
                "crates/norn-cell-wasm/src/lib.rs", "NORN_PARITY_PROFILE",
            ):
                cases[name] = cases[name] | {"demo-build"}
            probes["test-policy"] = dict(command="echo policy", inputs=scripts["test-policy"]["inputs"])
            for name, owners in cases.items():
                if name.startswith(("tools/norn-ts/", "packages/norn-sdk/")):
                    cases[name] = owners | {"test-policy"}
            (root / "moon.yml").write_text(yaml.safe_dump({"tasks": probes}))
            env = dict(PATH=os.environ["PATH"], HOME=tmp, MOON_CACHE="read-write", MOON_LOG="error")
            def run(*cmd):
                subprocess.run(cmd, cwd=root, env=env, check=True, stdout=subprocess.PIPE)
            run("git", "init", "-q", "-b", "main")
            # Moon 2.6.8 stores the exact inputs behind each task hash. Check
            # every path and variable independently on both sides of the edit,
            # then exercise cold, warm, selective and combined cache restores.
            cache = root / ".moon/cache"
            selective = "tools/norn-ts/test/sample.test.ts"
            phases = {"cold": set(cases), "warm": set(), "selective": {selective}, "combined": set(cases) - {selective}}
            for phase, edits in phases.items():
                for name in edits:
                    if "/" in name:
                        (root / name).parent.mkdir(parents=True, exist_ok=True)
                        (root / name).write_text(f"{phase}-{name}")
                    elif phase != "cold":
                        env[name] = "0"
                run("git", "add", "moon.yml", "tools", "crates", "scripts", "fixtures", ".config")
                run("git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", "commit", "-qm", "change", "--allow-empty")
                run("moon", "run", *(f"rust:{task}" for task in probes))
                report = json.loads((cache / "runReport.json").read_bytes())
                ran = {action["node"]["params"]["target"].split(":")[1] for action in report["actions"]
                       if action["node"]["action"] == "run-task" and not action["status"].startswith("cached")}
                expected = set(probes) if phase == "cold" else set().union(*(cases[name] for name in edits))
                self.assertEqual(ran, expected, phase)
                if phase in ("cold", "combined"):
                    self.check_moon_inputs(root, probes, cases, env)

    def check_moon_inputs(self, root, probes, cases, env):
        cache = root / ".moon/cache"
        digests = {name: hashlib.sha256((root / name).read_bytes()).hexdigest() if "/" in name else env.get(name)
                   for name in cases}
        for task in probes:
            state = json.loads((cache / "states/rust" / task / "lastRun.json").read_bytes())
            key = state["hash"]
            blob = (cache / "blobs" / key[:2] / key[2:]).read_bytes()
            self.assertEqual(hashlib.sha256(blob).hexdigest(), key)
            inputs, = json.loads(blob)
            actual = inputs["inputs"] | inputs["inputEnv"]
            self.assertEqual({name: actual[name] for name in cases if name in actual},
                             {name: digests[name] for name, owners in cases.items() if task in owners}, task)

    def test_isolated_authoring_runs_every_dependency_in_the_shared_pass(self):
        tasks = yaml.safe_load((affected.REPO / "tools/norn-ts/moon.yml").read_text())["tasks"]
        self.assertEqual(set(tasks["test"]["deps"]), {"~:suite", "~:dev-host"})
        self.assertEqual(tasks["suite"]["deps"], ["~:prepare"])
        self.assertIn("~:lint-effect", tasks["typecheck"]["deps"])
        lint = tasks["lint-effect"]
        self.assertEqual(lint["command"], "bun run lint:effect")
        self.assertEqual(lint["inputs"], tasks["typecheck"]["inputs"])
        self.assertIn("~:install", lint["deps"])
        plan = next(step for step in self.jobs["plan"]["steps"] if step.get("id") == "plan")
        self.assertEqual(plan["env"]["NORN_PR_TESTS_REQUIRED"],
                         "${{ github.event_name == 'pull_request' && !github.event.pull_request.draft }}")
        self.assertEqual(set(tasks["dev-host"]["deps"]), {"~:install", "rust:native", "wasm:cell"})
        for name in ("suite", "dev-host"):
            self.assertEqual(tasks[name]["command"], f"bash scripts/ci/authoring-tests.sh --{name}")
        self.assertEqual(set(tasks["prepare"]["deps"]), {
            "~:install", "~:typecheck", "~:fixtures", "~:smoke", "rust:native", "wasm:checker"})
        wasm = yaml.safe_load((affected.REPO / "crates/norn-checker-wasm/moon.yml").read_text())["tasks"]
        for package in ("checker", "cell"):
            self.assertEqual(wasm[package]["deps"], ["rust:refresh"])
            self.assertEqual(wasm[package]["options"]["priority"], "high")
        for package in ("checker", "cell", "cell-conformance"):
            mutex = "wasm-cell-cargo" if package.startswith("cell") else "wasm-cargo"
            self.assertEqual(wasm[package]["options"]["mutex"], mutex)
            self.assertIn(f"~:{package}", wasm[f"compare-{package.split('-')[0]}"]["deps"])
        self.assertEqual(tasks["smoke"]["deps"], ["rust:native"])
        self.assertIn("authoring-tests.sh --smoke", tasks["smoke"]["script"])

    def test_authoring_modes_preserve_coverage_and_propagate_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            for name in ("authoring-tests.sh", "task-env.sh"):
                shutil.copyfile(affected.REPO / "scripts/ci" / name, root / "scripts/ci" / name)
            (root / "tools/norn-ts/test").mkdir(parents=True)
            (root / "tools/norn-ts/test/example.test.ts").touch()
            bun = root / "bun"
            bun.write_text("""#!/bin/bash
set -eu
[[ -x $NORN_BIN && -x $NORN_DEV_HOST_BIN ]]
case $1 in
  -e) echo 1; exit ;;
  test)
    [[ $NORN_CHECKER_WASM_PKG == "$RUNNER_TEMP/target/moon/wasm/checker" ]]
    for arg in "$@"; do
      if [[ $arg == --reporter-outfile=* ]]; then
        echo '<testsuites><testsuite file="test/example.test.ts"><testcase/></testsuite></testsuites>' > "${arg#*=}"
      fi
    done ;;
  crates/norn-cell-do/tests/v2_dev_host.ts)
    [[ $2 == "$RUNNER_TEMP/target/moon/wasm/cell" ]] ;;
  *) exit 2 ;;
esac
echo "$1"
if [[ $1 == "$FAIL" ]]; then exit 19; fi
""")
            bun.chmod(0o755)
            (root / "target/moon/native").mkdir(parents=True)
            for tool in ("norn", "norn-dev-host"):
                (root / "target/moon/native" / tool).symlink_to(bun)
            host = "crates/norn-cell-do/tests/v2_dev_host.ts"
            for args, expected in (([], ["test", host]), (["--suite"], ["test"]), (["--dev-host"], [host])):
                for fail in ("", *expected):
                    env = dict(PATH=tmp + os.pathsep + os.defpath, RUNNER_TEMP=tmp, HOME=tmp, FAIL=fail)
                    run = subprocess.run(["bash", "scripts/ci/authoring-tests.sh", *args], cwd=root,
                                         env=env, text=True, stdout=subprocess.PIPE)
                    self.assertEqual(run.returncode, 19 if fail else 0)
                    self.assertEqual(run.stdout.splitlines(), expected[:expected.index(fail)+1] if fail else expected)

    def test_low_core_full_checks_execute_shared_producers_once(self):
        # Exercise Moon's real dependency and cache flags with cheap stand-ins.
        # Keep the fixture independent of credentials and the outer Moon run.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "workspace"
            env = dict(PATH=os.pathsep.join([tmp, os.environ["PATH"]]), HOME=tmp, RUNNER_TEMP=tmp,
                       MOON_CACHE="read", RUNNER_ENVIRONMENT="github-hosted")
            (Path(tmp) / "nproc").write_text("#!/bin/sh\necho 4\n")
            (Path(tmp) / "nproc").chmod(0o755)
            moon = shutil.which("moon")
            if moon is None:
                self.fail("the pinned Moon binary is required for scheduler checks")
            env["REAL_MOON"] = moon
            env["GITHUB_STEP_SUMMARY"] = str(Path(tmp) / "summary")
            (Path(tmp) / "moon").write_text('#!/bin/sh\necho "$*" >> calls\nexec "$REAL_MOON" "$@"\n')
            (Path(tmp) / "moon").chmod(0o755)
            (root / "scripts/ci").mkdir(parents=True)
            for name in ("moon-group.sh", "affected.py", "task-env.sh"):
                shutil.copyfile(affected.REPO / "scripts/ci" / name, root / "scripts/ci" / name)
            (root / ".moon").mkdir()
            (root / ".moon/workspace.yml").write_text("projects: {scripts: scripts, authoring: authoring}\n")
            (root / "authoring").mkdir()
            (root / "scripts/moon.yml").write_text("""
tasks:
  checks:
    command: noop
    deps: ["authoring:suite", "~:clients"]
  clients:
    script: |
      source ci/task-env.sh --cache-functions
      report() {
        echo '{"version":6,"session_duration_ns":1000000000,"hits":2,"misses":1,"unconsulted":0,"prefetched_actions":4,"downloaded_bytes":1048576,"uploaded_bytes":0,"predictions_loaded":8,"remote_manifest_lookups":1,"remote_failures":0,"remote_skipped":0}' > "$MBX_STATS_REPORT"
      }
      with_checks_cache lint report
      echo "clients $CARGO_BUILD_JOBS" >> ../trace
    env:
      CARGO_BUILD_JOBS: "${NORN_CI_AUX_JOBS:-8}"
    deps: ["authoring:install"]
""")
            (root / "authoring/moon.yml").write_text("""
tasks:
  install:
    script: echo install >> ../trace
    options: {cache: false}
  prepare:
    command: noop
    deps: ["~:install"]
    options: {cache: false}
  suite:
    script: echo test >> ../trace
    deps: ["~:prepare"]
""")
            for command in (["git", "init", "-q", "-b", "main"], ["git", "add", "."],
                            ["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", "commit", "-qm", "base"],
                            ["bash", "scripts/ci/moon-group.sh", "checks", "--summary", "detailed"]):
                subprocess.run(command, cwd=root, env=env, check=True, stdout=subprocess.PIPE)
            summary = (Path(tmp) / "summary").read_text()
            self.assertEqual(summary.count("Moon pass took"), 2)
            self.assertEqual(summary.count("| lint | 1.0 | 2 | 1 | 0 | 4 | 1.0 |"), 1)
            self.assertFalse(list(Path(tmp).glob("norn-mbx.*")))
            self.assertIn("`scripts:clients`", summary)
            self.assertIn("`authoring:suite`", summary)
            self.assertEqual((root / "calls").read_text().splitlines(), [
                "query tasks", "run scripts:clients authoring:prepare --summary detailed",
                "run authoring:suite --upstream none --cache off --summary detailed"])
            self.assertEqual((root / "trace").read_text().splitlines(), ["install", "clients 2", "test"])

    def test_runner_profiles_preserve_affected_tasks_and_cache_authority(self):
        with tempfile.TemporaryDirectory() as tmp:
            def stub(name, script):
                path = Path(tmp) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("#!/bin/sh\n" + script + "\n")
                path.chmod(0o755)

            stub("nproc", 'echo "$CPUS"')
            stub("python3", 'if [ "$1" != -c ]; then printf "%s\\n" norn-ir rust:clippy wasm:parity authoring:suite; fi')
            stub("mbx", 'test "$1" = setup && test -z "${CARGO_INCREMENTAL+x}"')
            stub(".local/share/mbx/bin/cargo", "exit 1")
            stub("moon", 'test "$CARGO_PROFILE_TEST_LTO:$MBX_SHARED_INCREMENTAL" = off:true || exit 1\n'
                 'echo "RUN ${MOON_CONCURRENCY:-auto} ${NORN_CI_AUX_JOBS:-8} $MBX_GC_MAX_SIZE $NORN_CI_CRATES $MBX_REMOTE_MODE $*"')
            env = dict(PATH=os.pathsep.join([tmp, os.defpath]), HOME=tmp, RUNNER_TEMP=tmp,
                       CARGO_INCREMENTAL="0", NORN_CI_SCOPE="affected", NORN_MBX_BUCKET="stub", NORN_MBX_ENDPOINT="stub",
                       AWS_ACCESS_KEY_ID="stub", AWS_SECRET_ACCESS_KEY="stub")
            aux_out = subprocess.check_output(
                ["bash", "scripts/ci/moon-group.sh", "native-aux"],
                cwd=affected.REPO,
                env=dict(env, RUNNER_ENVIRONMENT="self-hosted", CPUS="8", NORN_FEATURES_KEY="canonical=false,datafusion=true"),
                text=True,
            )
            self.assertIn("aux_jobs=6", aux_out)
            cmd = ["bash", "scripts/ci/moon-group.sh", "checks", "--summary", "detailed"]
            for runner, cpus, overrides, limits in (
                ("github-hosted", 4, {}, "2 2 16GiB"),
                ("github-hosted", 1, {}, "1 1 16GiB"),
                ("self-hosted", 2, {}, "1 2 24GiB"),
                ("self-hosted", 8, {}, "auto 4 24GiB"),
                ("self-hosted", 32, {}, "auto 8 24GiB"),
                ("", 4, {}, "auto 8 16GiB"),
                ("", 4, {"NORN_CI_PROFILE": "warm"}, "2 2 24GiB"),
                ("github-hosted", 4, {"MOON_CONCURRENCY": "3", "MBX_GC_MAX_SIZE": "9GiB",
                                     "NORN_CI_AUX_JOBS": "1"}, "3 1 9GiB"),
            ):
                with self.subTest(runner=runner, cpus=cpus, overrides=overrides):
                    settings = dict(env, RUNNER_ENVIRONMENT=runner, CPUS=str(cpus), **overrides)
                    output = subprocess.check_output(cmd, cwd=affected.REPO, env=settings, text=True)
                    runs = [line for line in output.splitlines() if line.startswith("RUN ")]
                    groups = ["rust:clippy wasm:parity authoring:prepare",
                              "authoring:suite --upstream none --cache off"] if cpus <= 4 else [
                        "rust:clippy wasm:parity authoring:suite"]
                    self.assertEqual(runs, [
                        f"RUN {limits} norn-ir read-only run {group} --summary detailed" for group in groups])
            # Release status always consumes the complete first shard. A
            # partial run without that consumer must retain its own key.
            stub("moon", 'echo "RUN ${NORN_CI_CRATES-unset} $*"')
            stub("python3", 'if [ "$1" != -c ]; then printf "%s\\n" "$CRATES" $TARGETS; fi')
            native = ["bash", "scripts/ci/moon-group.sh", "native-1"]
            for crates, targets, expected in (
                ("none", "scripts:runnable-status", "unset"),
                ("norn-cell norn-api", "rust:tests-1 scripts:runnable-status", "unset"),
                ("norn-ir", "rust:tests-1", "norn-ir"),
                ("", "rust:tests-1", "unset"),
            ):
                settings = dict(env, CPUS="8", CRATES=crates, TARGETS=targets, NORN_CI_CRATES="stale")
                output = subprocess.check_output(native, cwd=affected.REPO, env=settings, text=True)
                runs = [line for line in output.splitlines() if line.startswith("RUN ")]
                wanted = [f"RUN {expected} run rust:tests-1"]
                if "scripts:runnable-status" in targets:
                    wanted.append("RUN unset run scripts:runnable-status")
                self.assertEqual(runs, wanted)

            stub("moon", 'echo "RUN ${NORN_NATIVE_GATE_HIT:-miss} $*"; exit "${FAIL:-0}"')
            for cpus, hit, concurrency, overlap in (
                ("8", "", "", True), ("16", "false", "2", True), ("4", "", "", False),
                ("8", "true", "", False), ("8", "", "1", False),
            ):
                settings = dict(env, CPUS=cpus, CRATES="none", TARGETS="scripts:runnable-status",
                                RUNNER_ENVIRONMENT="self-hosted", NORN_NATIVE_GATE_HIT=hit,
                                MOON_CONCURRENCY=concurrency)
                output = subprocess.check_output(native, cwd=affected.REPO, env=settings, text=True)
                first = "rust:tests-1 scripts:prepare-gate" if overlap else "rust:tests-1"
                ready = "true" if overlap else hit or "miss"
                self.assertEqual([line for line in output.splitlines() if line.startswith("RUN ")], [
                    f"RUN {hit or 'miss'} run {first}", f"RUN {ready} run scripts:runnable-status"])
                if overlap:
                    failed = subprocess.run(native, cwd=affected.REPO, env=dict(settings, FAIL="17"),
                                            capture_output=True, text=True)
                    self.assertEqual(failed.returncode, 17)
                    self.assertNotIn("run scripts:runnable-status", failed.stdout)

            # A baked standalone worker has no runner label or remote secrets.
            stub(".local/bin/.norn-ci-warm", "")
            store = Path(tmp) / ".local/share/norn-ci/mbx"
            store.mkdir(parents=True)
            store.with_name("uv").mkdir()
            stub("mbx", 'test "$MBX_CACHE_DIR" = "$HOME/.local/share/norn-ci/mbx"')
            stub("python3", 'if [ "$1" != -c ]; then printf "%s\\n" norn-ir rust:tests-2 rust:features; fi')
            stub("moon", 'echo "UV=$UV_CACHE_DIR"\n'
                 'echo "RUN $MOON_CONCURRENCY $NORN_CI_AUX_JOBS $MBX_GC_MAX_SIZE ${MBX_REMOTE_URL:-local} $*"')
            standalone = dict(PATH=env["PATH"], HOME=tmp, RUNNER_TEMP=tmp, CPUS="4", NORN_CI_SCOPE="affected")
            output = subprocess.check_output(["bash", "scripts/ci/moon-group.sh", "native-2"],
                                             cwd=affected.REPO, env=standalone, text=True)
            self.assertIn("RUN 2 2 24GiB local run rust:tests-2 rust:features", output)
            self.assertIn(f"pre-warmed dir={store}", output)
            self.assertIn(f"UV={store.with_name('uv')}", output)
            self.assertIn("UV=custom", subprocess.check_output(cmd, cwd=affected.REPO,
                                                              env=dict(standalone, UV_CACHE_DIR="custom"), text=True))
            stub("python3", 'if [ "$1" != -c ]; then printf "%s\n" norn-ir rust:clippy; fi')
            solo = subprocess.check_output(cmd, cwd=affected.REPO, env=dict(env, CPUS="8", RUNNER_ENVIRONMENT="self-hosted",
                                                                            MOON_CONCURRENCY="3"), text=True)
            self.assertIn("RUN 3 8 24GiB", solo)
            stub("moon", 'echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE"')
            for shard in ("native-tests", "native-aux"):
                output = subprocess.check_output(["bash", "scripts/ci/moon-group.sh", shard],
                                                 cwd=affected.REPO, env=dict(env, CPUS="8"), text=True)
                self.assertIn("norn-oss-native-2 read-only", output)
            for shard in ("checks-lint", "checks-runtime", "checks-cell"):
                output = subprocess.check_output(["bash", "scripts/ci/moon-group.sh", shard],
                                                 cwd=affected.REPO, env=dict(env, CPUS="8"), text=True)
                self.assertIn("norn-oss-checks read-only", output)

            stub("python3", 'if [ "$1" != -c ]; then printf "%s\\n" norn-ir rust:clippy authoring:suite; fi')
            stub("moon", 'echo "$*"; exit 19')
            failed = subprocess.run(cmd, cwd=affected.REPO, env=dict(env, CPUS="4"), capture_output=True, text=True)
            self.assertEqual(failed.returncode, 19)
            self.assertIn("authoring:prepare", failed.stdout)
            self.assertNotIn("run authoring:suite", failed.stdout)
            stub("moon", 'echo "rust:clippy | error[E0308]: wrong type"; echo " --> app.rs:1"; '
                 'echo note; echo hint; echo "unrelated noise"; exit 19')
            failed = subprocess.run(["bash", "scripts/ci/moon-group.sh", "checks-lint"], cwd=affected.REPO,
                                    env=dict(env, CPUS="4", GITHUB_ACTIONS="true"), capture_output=True, text=True)
            self.assertEqual(failed.returncode, 19)
            tail = failed.stdout.split("unrelated noise")[-1]
            self.assertIn("error[E0308]", tail)
            self.assertIn("app.rs:1", tail)
            bad = subprocess.run(cmd, cwd=affected.REPO, env=dict(env, NORN_CI_PROFILE="typo"), capture_output=True)
            self.assertEqual(bad.returncode, 2)
            self.assertIn(b"NORN_CI_PROFILE", bad.stderr)

    def test_clippy_profiles_forward_cargo_arguments_and_keep_checker_strict(self):
        wasm = yaml.safe_load((affected.REPO / "crates/norn-checker-wasm/moon.yml").read_text())
        script = wasm["tasks"]["target"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp) / "cargo"
            cargo.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            cargo.chmod(0o755)
            for profile in ("native", "checker-wasm", "cell-wasm"):
                with self.subTest(profile=profile):
                    if profile != "native":
                        self.assertIn(f"clippy {profile} --locked -p norn-{profile} ", script)
                    args = subprocess.check_output(
                        ["bash", "scripts/ci/task-env.sh", "clippy", profile, "--locked", "-p", "sample"],
                        cwd=affected.REPO, env={"PATH": os.pathsep.join([tmp, os.defpath])}, text=True,
                    ).splitlines()
                    self.assertEqual(args[:7], ["clippy", "--locked", "-p", "sample", "--", "-D", "warnings"])
                    if profile == "checker-wasm":
                        self.assertEqual(args[7:], [])
                    else:
                        self.assertIn("clippy::similar_names", args[7:])

    def test_compiler_sessions_keep_both_demo_invocations_and_ignore_invalid_reports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = """source scripts/ci/task-env.sh --cache-functions
record() { echo "$MBX_STATS_REPORT"; }
with_checks_cache demo record
echo "${MBX_STATS_REPORT:-unset}"
"""
            stats = dict(version=6, session_duration_ns=1_500_000_000, hits=95, misses=12,
                         unconsulted=51, prefetched_actions=1079, downloaded_bytes=12 * 2**30,
                         uploaded_bytes=2**21, predictions_loaded=1100, remote_manifest_lookups=1,
                         remote_failures=0, remote_skipped=3)
            for _ in range(2):
                path, parent = subprocess.check_output(["bash", "-ec", script], cwd=affected.REPO,
                                                       env=dict(NORN_CI_MBX_REPORTS=tmp), text=True).splitlines()
                self.assertEqual(parent, "unset")
                Path(path).write_text(json.dumps(stats))
            (root / "checker.1.json").write_text("truncated")
            (root / "cell.2.json").write_text(json.dumps(dict(stats, hits="untrusted")))
            (root / "custom.3.json").write_text(json.dumps(stats))
            (root / "lint.4.json").symlink_to(path)
            (root / "native.5.json").write_text(json.dumps(dict(stats, remote_failures=-1)))
            (root / "shard-1.6.json").write_text(json.dumps(dict(stats, hits=0, predictions_loaded=0, remote_failures=1)))
            (root / "wasm-target.7.json").write_text(json.dumps(stats))
            rows = affected.compiler_sessions(root)
            self.assertEqual(rows[3:], ["| demo | 1.5 | 95 | 12 | 51 | 1079 | 12288.0 | 2.0 | 1100 | 1 | 0 | 3 |"] * 2
                             + ["| shard-1 | 1.5 | 0 | 12 | 51 | 1079 | 12288.0 | 2.0 | 0 | 1 | 1 | 3 |",
                                "| wasm-target | 1.5 | 95 | 12 | 51 | 1079 | 12288.0 | 2.0 | 1100 | 1 | 0 | 3 |"])
            self.assertTrue(all(row.count("|") == 13 for row in rows[1:]))
            self.assertEqual(affected.compiler_sessions(root / "empty"), [])
            state = dict(stats, shared_state_restored_compilations=2, shared_state_fetched_bytes=2**20,
                         shared_state_fetch_duration_ns=250_000_000, shared_state_unpack_duration_ns=10_000_000,
                         shared_state_packed_units=3, shared_state_packed_bytes=2**21, shared_state_pack_duration_ns=0)
            for value in [False, "bad", -1, 2**64, 2]:
                (root / "native.8.json").write_text(json.dumps(dict(state, shared_state_restored_compilations=value)))
                updated = affected.compiler_sessions(root)
                self.assertEqual(any("Seeded compilations" in row for row in updated), value == 2)
            self.assertEqual(updated[-1], "| native | 2 | 1.0 | 0.25 | 0.01 | 3 | 2.0 | 0.00 |")

    def test_prefetch_split_waits_for_a_matching_base_writer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            helper = "scripts/ci/task-env.sh"
            (root / "scripts/ci").mkdir(parents=True)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for seeded in (False, True):
                (root / helper).write_text("# previous task setup")
                if seeded:
                    shutil.copyfile(affected.REPO / helper, root / helper)
                subprocess.run(["git", "add", helper], cwd=root, check=True)
                shutil.copyfile(affected.REPO / helper, root / helper)
                subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                "commit", "-qm", "base", "--allow-empty"], cwd=root, check=True)
                command = f'source {helper} --cache-functions\n' + """
nproc() { echo 8; }
show() { echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE $CARGO_TARGET_DIR"; }
for lane in lint cell checker demo; do with_checks_cache "$lane" show; done
show
"""
                output = subprocess.check_output(["bash", "-ec", command], cwd=root, text=True,
                                                 env=dict(NORN_CI_SCOPE="affected", NORN_CI_BASE="HEAD",
                                                          CARGO_TARGET_DIR="target",
                                                          MBX_REMOTE_NAMESPACE="norn-oss-checks", MBX_REMOTE_MODE="read-only"))
                expected = []
                for lane in ("lint", "cell", "checker", "demo", ""):
                    namespace = "norn-oss-checks" + (f"/{lane}" if seeded and lane else "")
                    target = "target/ci-oracles" if lane in ("cell", "checker") else "target"
                    expected.append(f"{namespace} read-only {target}")
                self.assertEqual(output.splitlines(), expected)

    def test_native_auxiliary_cache_preserves_modes_commands_and_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            (root / "crates/norn-cell-rivet").mkdir(parents=True)
            for name in ("features.sh", "rivet.sh", "task-env.sh"):
                shutil.copyfile(affected.REPO / "scripts/ci" / name, root / "scripts/ci" / name)
            for name, body in {"cargo-deny": "echo cargo-deny 0.22.2", "cargo": """
case "$1 $2" in
  'nextest --version') echo cargo-nextest 0.9.152 test; exit ;;
  run*) if [ "$FAIL" = gate ]; then echo "gate refused"; exit 23; fi; exit ;;
  fmt*|deny*) exit ;;
esac
echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE $MBX_STATS_REPORT $RUSTDOCFLAGS $*"
if [ "$1" = "$FAIL" ]; then exit 19; fi
"""}.items():
                (root / name).write_text("#!/bin/sh\n" + body)
                (root / name).chmod(0o755)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for rev in ("old", "writer", "head"):
                (root / "Cargo.lock").write_text(rev)
                subprocess.run(["git", "add", "Cargo.lock" if rev == "old" else "."], cwd=root, check=True)
                subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                "commit", "-qm", rev], cwd=root, check=True)
            prefix = "norn-oss-native-2"
            for base, namespace in [("HEAD~2", prefix), ("HEAD~1", prefix), ("HEAD~1", "custom"), ("", prefix)]:
                mode = "read-only" if base else "read-write"
                env = dict(PATH=f"{root}:/usr/bin:/bin", TMPDIR=tmp, NORN_CI_BASE=base, NORN_CI_CRATES="norn-cell",
                           NORN_CI_SCOPE="affected" if base else "full", NORN_CI_FEATURES_MODE="pr",
                           GITHUB_EVENT_NAME="pull_request" if base else "push", NORN_CI_MBX_REPORTS=tmp,
                           MBX_REMOTE_NAMESPACE=namespace, MBX_REMOTE_MODE=mode)
                for script, lanes in [("features", ["datafusion-check"]),
                                      ("rivet", ["rivet-clippy", "rivet-doc", "rivet-test"])]:
                    cmd = ["bash", f"scripts/ci/{script}.sh"]
                    rows = subprocess.check_output(cmd, cwd=root, env=env, text=True).splitlines()
                    if script == "rivet" and not base:
                        lanes = [lane for lane in lanes for _ in range(2)]
                    self.assertEqual(len(rows), len(lanes))
                    self.assertEqual(len({row.split()[2] for row in rows}), len(rows))
                    for i, (row, lane) in enumerate(zip(rows, lanes, strict=True)):
                        scoped = namespace == prefix and base != "HEAD~2" and lane != "rivet-test"
                        self.assertTrue(row.startswith(f"{namespace}{'/' + lane if scoped else ''} {mode} {tmp}/{lane}."))
                        if script == "rivet":
                            self.assertEqual("--features conformance" in row, bool(base or i % 2))
                            self.assertEqual("-D warnings" in row, lane != "rivet-test")
                    failed = subprocess.run(cmd, cwd=root, env=dict(env, FAIL="doc" if script == "rivet" else "check"),
                                            capture_output=True)
                    self.assertEqual(failed.returncode, 19)
                    if script == "rivet":
                        gate_failed = subprocess.run(cmd, cwd=root, env=dict(env, FAIL="gate"),
                                                     capture_output=True, text=True)
                        self.assertEqual(gate_failed.returncode, 23)
                        self.assertIn("gate refused", gate_failed.stdout)

    def test_wasm_target_prefetch_follows_the_base_writer_and_records_each_command(self):
        config = "crates/norn-checker-wasm/moon.yml"
        script = yaml.safe_load((affected.REPO / config).read_text())["tasks"]["target"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            helper = "scripts/ci/task-env.sh"
            shutil.copyfile(affected.REPO / helper, root / helper)
            (root / config).parent.mkdir(parents=True)
            cargo = root / "cargo"
            cargo.write_text('#!/bin/sh\necho "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE $MBX_STATS_REPORT $CARGO_TARGET_DIR $*"\n'
                             'if [ "$1" = "$FAIL" ]; then exit 19; fi\n')
            cargo.chmod(0o755)
            nproc = root / "nproc"
            nproc.write_text('#!/bin/sh\necho "${TEST_CPUS:-8}"\n')
            nproc.chmod(0o755)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for seeded in (False, True):
                if seeded:
                    shutil.copyfile(affected.REPO / config, root / config)
                subprocess.run(["git", "add", "."], cwd=root, check=True)
                subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                "commit", "-qm", "base"], cwd=root, check=True)
                for mode, cpus in (("read-only", "8"), ("read-write", "4")):
                    env = dict(PATH=tmp + os.pathsep + os.defpath, NORN_CI_BASE="HEAD", NORN_CI_MBX_REPORTS=tmp,
                               NORN_CI_SCOPE="affected" if mode == "read-only" else "full", TEST_CPUS=cpus,
                               MBX_REMOTE_NAMESPACE="norn-oss-checks", MBX_REMOTE_MODE=mode)
                    output = subprocess.check_output(["bash", "-c", script], cwd=root, env=env, text=True)
                    rows = [line.split() for line in output.splitlines()]
                    expected = "norn-oss-checks" + ("/wasm-target" if seeded or mode == "read-write" else "")
                    self.assertEqual([row[4] for row in rows], ["check", "check", "clippy", "clippy"])
                    self.assertEqual(len({row[2] for row in rows}), 4)
                    if cpus == "8":
                        self.assertTrue(all(row[3].endswith("/wasm/check") for row in rows[:2]))
                        self.assertTrue(all(row[3].endswith("/wasm/clippy") for row in rows[2:]))
                    else:
                        self.assertTrue(all(row[3].endswith("/wasm") for row in rows))
                    for row in rows:
                        self.assertEqual(row[:2], [expected, mode])
                        self.assertRegex(Path(row[2]).name, r"^wasm-target\.\d+\.json$")
                        self.assertIn("--locked", row)
                        self.assertEqual(row[row.index("--target") + 1], "wasm32-unknown-unknown")
                    self.assertIn("--no-default-features", rows[1])
                    failed = subprocess.run(["bash", "-c", script], cwd=root, env=dict(env, FAIL="clippy"),
                                            capture_output=True, text=True)
                    self.assertEqual((failed.returncode, len(failed.stdout.splitlines())), (19, 3))

    def test_native_clippy_uses_its_own_prefetch_history_without_changing_permissions(self):
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp) / "cargo"
            cargo.write_text('#!/bin/sh\necho "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE"\nexit 19\n')
            cargo.chmod(0o755)
            for mode in ("read-write", "read-only"):
                for source, expected in (("norn-oss-checks", "norn-oss-checks/lint"), ("custom", "custom")):
                    result = subprocess.run(["bash", "scripts/ci/task-env.sh", "clippy", "native", "--locked"],
                                            cwd=affected.REPO, capture_output=True, text=True,
                                            env=dict(PATH=tmp + os.pathsep + os.defpath, MBX_REMOTE_MODE=mode,
                                                     MBX_REMOTE_NAMESPACE=source))
                    self.assertEqual(result.returncode, 19)
                    self.assertEqual(result.stdout.strip(), f"{expected} {mode}")

    def test_oracle_targets_follow_cache_and_cpu_capacity(self):
        with tempfile.TemporaryDirectory() as tmp:
            nproc = Path(tmp) / "nproc"
            nproc.write_text('#!/bin/sh\necho "$CPUS"\n')
            nproc.chmod(0o755)
            script = """source scripts/ci/task-env.sh --cache-functions
show() { echo "$CARGO_TARGET_DIR ${CARGO_BUILD_JOBS:-default}"; }
for lane in cell checker demo lint; do with_checks_cache "$lane" show; done
show
"""
            for cores, namespace, jobs, separate in [(4, "norn-oss-checks", "", False), (8, "", "", False),
                                                      (8, "norn-oss-checks", "", True), (16, "norn-oss-checks", "2", True)]:
                env = dict(PATH=tmp + os.pathsep + os.defpath, CPUS=str(cores), MBX_REMOTE_NAMESPACE=namespace,
                           CARGO_TARGET_DIR="custom", CARGO_BUILD_JOBS=jobs)
                rows = subprocess.check_output(["bash", "-eu", "-c", script], cwd=affected.REPO, env=env, text=True)
                shared = f"custom {jobs or 'default'}"
                oracle = f"custom/ci-oracles {jobs or '4'}" if separate else shared
                self.assertEqual(rows.splitlines(), [oracle, oracle, shared, shared, shared])

    def test_native_parity_can_start_before_wasm_and_still_runs_all_consumers(self):
        tasks = yaml.safe_load((affected.REPO / "crates/norn-checker-wasm/moon.yml").read_text())["tasks"]
        profile = self.jobs["test"]["env"]["NORN_PARITY_PROFILE"]
        self.assertEqual(profile, "dev")
        for name in ("checker", "cell"):
            task = tasks[f"{name}-oracle"]
            self.assertIn("$NORN_PARITY_PROFILE", task["inputs"])
            self.assertIn(f"group://crates-{name}-oracle", task["inputs"])
            self.assertEqual(task["deps"], ["rust:refresh"])
            self.assertEqual(task["options"]["mutex"], "oracle-cargo")
            self.assertEqual(task["outputs"], [f"/target/moon/native-parity/{name}/**/*"])
        self.assertEqual(tasks["demo-build"]["options"]["mutex"], "native-cargo")
        self.assertEqual(tasks["demo-build"]["deps"], ["rust:refresh"])
        self.assertEqual(tasks["cell-oracle"]["options"]["priority"], "high")
        for task in ("checker", "cell", "cell-conformance"):
            self.assertIn("/crates/norn-checker-wasm/scripts/build-pkg.sh", tasks[task]["inputs"])
        consumers = {
            "demo": {"~:cell", "~:cell-oracle", "~:demo-build"},
            "compare-checker": {"~:checker", "~:checker-oracle"},
            "compare-cell": {"~:cell", "~:cell-conformance", "~:cell-oracle"},
        }
        self.assertEqual(set(tasks["parity"]["deps"]), {f"~:{name}" for name in consumers})
        for name, deps in consumers.items():
            self.assertEqual(set(tasks[name]["deps"]), deps)
            self.assertIn("group://wasm-parity-inputs", tasks[name]["inputs"])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            for name in ("wasm-parity.sh", "task-env.sh"):
                shutil.copyfile(affected.REPO / "scripts/ci" / name, root / "scripts/ci" / name)
            (root / "crates/norn-cell-do").mkdir(parents=True)
            artifact = json.dumps(dict(reason="compiler-artifact", target=dict(kind=["test"], name="suites"),
                                       executable=str(root / "host")))
            for name, body in {
                "strip": 'echo "$*" > stripped',
                "host": 'echo "host $* $NORN_CELL_WASM_DEMO" >> ../../trace\n'
                        'if [ -z "$SKIP" ]; then echo "demo: offline refused; hosted commit ok"; fi\n'
                        'exit "${HOST_STATUS:-0}"',
                "wasm-bindgen": "echo wasm-bindgen 0.2.129",
                "cargo": 'echo "cargo $* ${NORN_CELL_WASM_DEMO:-}" >> trace\n'
                         'echo "${MBX_REMOTE_NAMESPACE:-local} ${MBX_REMOTE_MODE:-local}" >> namespaces\n'
                         f"echo '{artifact}'",
                "node": 'echo "node $1" >> trace; exit "${NODE_STATUS:-0}"',
            }.items():
                stub = root / name
                stub.write_text("#!/bin/sh\n" + body + "\n")
                stub.chmod(0o755)
            env = dict(PATH=tmp + os.pathsep + os.defpath, RUNNER_TEMP=tmp, HOME=tmp)
            checker, cell, build, demo, *comparisons = (
                tasks[name]["command"].split() for name in ("checker-oracle", "cell-oracle", "demo-build", *consumers))
            for command in (checker, cell, build, demo):
                subprocess.run(command, cwd=root, env=env, check=True)
            trace = root / "trace"
            self.assertEqual(trace.read_text().count("--profile test "), 3)
            trace.unlink()
            namespaces = root / "namespaces"
            self.assertEqual(namespaces.read_text().splitlines(), ["local local"] * 3)
            namespaces.unlink()
            env.update(GITHUB_ACTIONS="true", NORN_PARITY_PROFILE=profile, MBX_REMOTE_NAMESPACE="norn-oss-checks", MBX_REMOTE_MODE="read-only")
            for command in (checker, cell, build, demo):
                subprocess.run(command, cwd=root, env=env, check=True)
            if os.uname().sysname == "Linux":
                self.assertEqual((root / "stripped").read_text().strip(), f"--strip-unneeded {root}/target/moon/native-parity/host/suites")
            self.assertEqual(trace.read_text().splitlines(), [
                "cargo test --locked --profile dev -p norn-checker-wasm --test parity -- --test-threads=1 ",
                "cargo test --locked --profile dev -p norn-cell-wasm ",
                "cargo test --locked --profile dev -p norn-cell-do --test suites --no-run --message-format=json-render-diagnostics ",
                f"host v2_routes:: --nocapture {root}/target/moon/wasm/cell"])
            for flag, code in (("SKIP", 1), ("HOST_STATUS", 19)):
                failed = subprocess.run(demo, cwd=root, env={**env, flag: "19"}, capture_output=True)
                self.assertEqual(failed.returncode, code)
            trace.unlink()
            for compare in comparisons:
                subprocess.run(compare, cwd=root, env=env, check=True)
            self.assertEqual(trace.read_text().splitlines(), [
                "node crates/norn-checker-wasm/tests/parity/parity.mjs",
                "node crates/norn-cell-wasm/tests/parity/parity.mjs"])
            self.assertEqual(namespaces.read_text().splitlines(), [
                f"norn-oss-checks/{name} read-only" for name in ("checker", "cell", "demo")])
            for compare in comparisons:
                failed = subprocess.run(compare, cwd=root, env=dict(env, NODE_STATUS="19"))
                self.assertEqual(failed.returncode, 19)

    def test_warm_cache_matches_ci_producers(self):
        bake = (affected.REPO / "scripts/ci/bake-warm-image.sh").read_text()
        native = yaml.safe_load((affected.REPO / "moon.yml").read_text())["tasks"]["native"]["script"]
        build = next(line.strip() for line in native.splitlines() if "cargo build" in line)
        self.assertLess(bake.index('MBX_REMOTE_NAMESPACE="norn-oss-checks"'), bake.index(build))
        self.assertLess(bake.index(build), bake.index('MBX_REMOTE_NAMESPACE="norn-oss-native-2"'))
        self.assertIn("with_checks_cache wasm-target cargo check --locked -p norn-checker-wasm", bake)
        self.assertIn('MBX_CACHE_DIR="$HOME/.local/share/norn-ci/mbx"', bake)
        self.assertIn('UV_CACHE_DIR="$HOME/.local/share/norn-ci/uv"', bake)
        self.assertIn("openapi-spec-validator==0.9.0", bake)
        self.assertIn("sdks/python/examples/requirements.txt", bake)
        self.assertIn('source_root=$HOME/actions-runner/_work/norn-oss/norn-oss', bake)
        self.assertLess(bake.index('mkdir "$source_root"'), bake.index('trap \'rm -rf -- "$work"'))
        self.assertLess(bake.index("export MBX_SHARED_INCREMENTAL=true"), bake.index(build))
        self.assertLess(bake.index("export CARGO_PROFILE_TEST_LTO=off"), bake.index(build))
        inputs = yaml.safe_load((affected.REPO / ".moon/tasks/all.yml").read_text())["implicitInputs"]
        self.assertIn("$CARGO_PROFILE_TEST_LTO", inputs)
        parity = (affected.REPO / "scripts/ci/wasm-parity.sh").read_text()
        for line in parity.splitlines():
            if line.strip().startswith("with_checks_cache ") and " cargo test " in line:
                command = line.strip().split(" -- ")[0].split(" --no-run")[0].removesuffix(" v2_routes::")
                command = command.replace('"$profile"', self.jobs["test"]["env"]["NORN_PARITY_PROFILE"])
                self.assertIn(f'(cd "$source_root" && {command} --no-run)', bake)
        self.assertIn('MBX_REMOTE_MODE="read-only"', bake)
        self.assertNotIn('MBX_REMOTE_MODE="read-write"', bake)

    def test_untrusted_preinstalled_tools_fall_back_to_pinned_download(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            baked = home / ".local/bin"
            baked.mkdir(parents=True)
            curl = home / "curl"
            curl.write_text("#!/bin/sh\nexit 33\n")
            curl.chmod(0o755)
            for tool in ("moon", "mbx"):
                with self.subTest(tool=tool):
                    candidate = baked / tool
                    candidate.write_text("#!/bin/sh\ntouch \"$HOME/executed\"\n")
                    candidate.chmod(0o755)
                    result = subprocess.run(["bash", f"scripts/ci/install-{tool}.sh", str(home / "out")],
                                            cwd=affected.REPO, env=dict(HOME=tmp, TMPDIR=tmp, PATH=tmp + os.pathsep + os.defpath))
                    self.assertEqual(result.returncode, 33)
                    self.assertFalse((home / "executed").exists())
                    self.assertFalse((home / "out" / tool).exists())

    def test_wasm_profile_pairs_share_targets_and_follow_main_writers(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            helper = "scripts/ci/task-env.sh"
            build = "scripts/ci/wasm-build.sh"
            shutil.copyfile(affected.REPO / helper, root / helper)
            package = root / "crates/norn-checker-wasm/scripts/build-pkg.sh"
            package.parent.mkdir(parents=True)
            package.write_text("""set -eu
echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE $CARGO_TARGET_DIR $CARGO_BUILD_JOBS $MBX_STATS_REPORT $1"
exit "${FAIL:-0}"
""")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            prefix = "norn-oss-checks"
            for seeded in (False, True):
                if seeded:
                    shutil.copyfile(affected.REPO / build, root / build)
                subprocess.run(["git", "add", "."], cwd=root, check=True)
                subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                "commit", "-qm", "base"], cwd=root, check=True)
                shutil.copyfile(affected.REPO / build, root / build)
                for mode in ("read-write", "read-only"):
                    env = dict(PATH=os.defpath, MBX_REMOTE_NAMESPACE=prefix, MBX_REMOTE_MODE=mode,
                               NORN_CI_SCOPE="affected" if mode == "read-only" else "full", NORN_CI_BASE="HEAD",
                               NORN_CI_MBX_REPORTS=tmp, NORN_CI_AUX_JOBS="4", CARGO_TARGET_DIR="custom")
                    for name in ("checker", "cell", "cell-conformance"):
                        profile = "wasm-cell" if name.startswith("cell") else "wasm-release"
                        expected = prefix + ("/" + profile if seeded or mode == "read-write" else "")
                        cmd = ["bash", build, name]
                        row = subprocess.check_output(cmd, cwd=root, env=env, text=True).split()
                        self.assertEqual(row[:4], [expected, mode, f"custom/{profile}", "4"])
                        self.assertRegex(Path(row[4]).name, rf"^wasm-{name}\.\d+\.json$")
                        self.assertEqual(row[5], f"{root}/target/moon/wasm/{name}")
                        failure = subprocess.run(cmd, cwd=root, env=dict(env, FAIL="19", CARGO_BUILD_JOBS="2"),
                                                 capture_output=True, text=True)
                        self.assertEqual((failure.returncode, failure.stdout.split()[3]), (19, "2"))

    def test_wasm_incremental_profile_tracks_the_base_writer(self):
        job = self.jobs["test"]
        script = next(step["run"] for step in job["steps"] if step.get("id") == "tasks")
        workflow = ".github/workflows/ci.yml"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github/workflows").mkdir(parents=True)
            (root / "scripts/ci").mkdir(parents=True)
            (root / "scripts/ci/moon-group.sh").write_text(
                'echo "$CARGO_PROFILE_WASM_RELEASE_LTO ${CARGO_PROFILE_WASM_CELL_LTO:-inherit} $CARGO_PROFILE_WASM_RELEASE_CODEGEN_UNITS"')
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for seeded in (False, True):
                (root / workflow).write_text((affected.REPO / workflow).read_text() if seeded else
                                             '      CARGO_PROFILE_WASM_RELEASE_LTO: "false"\n')
                subprocess.run(["git", "add", workflow], cwd=root, check=True)
                subprocess.run(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                "commit", "-qm", "base"], cwd=root, check=True)
                for scope in ("affected", "full"):
                    env = {k: v for k, v in job["env"].items() if k.startswith("CARGO_PROFILE_WASM_")}
                    env.update(NORN_CI_BASE="HEAD", NORN_CI_TASK="checks-runtime", NORN_CI_SCOPE=scope)
                    result = subprocess.check_output(["bash", "-eu", "-c", script], cwd=root, env=env, text=True)
                    expected = "off off 16" if seeded or scope == "full" else "false inherit 16"
                    self.assertEqual(result.splitlines()[-1], expected)

    def test_wasm_package_cache_distinguishes_ci_optimization_settings(self):
        groups = yaml.safe_load((affected.REPO / ".moon/tasks/all.yml").read_text())["fileGroups"]
        knobs = {key for key in self.jobs["test"]["env"] if key.startswith(("CARGO_PROFILE_WASM_", "NORN_WASM_"))}
        self.assertIn("NORN_WASM_OPT", knobs)
        self.assertTrue({"$" + key for key in knobs}.issubset(groups["wasm-package-options"]))

    def test_feature_planning_skips_only_empty_pr_work(self):
        plan_step = next(step for step in self.jobs["plan"]["steps"] if step.get("id") == "plan")
        self.assertEqual(plan_step["env"]["NORN_CI_FEATURES_MODE"], self.jobs["test"]["env"]["NORN_CI_FEATURES_MODE"])
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/ci").mkdir(parents=True)
            shutil.copyfile(affected.REPO / "scripts/ci/features.sh", root / "scripts/ci/features.sh")
            def git(*args):
                return subprocess.check_output(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid",
                                                *args], cwd=root, text=True).strip()
            git("init", "-q")
            git("add", ".")
            git("commit", "-qm", "base")
            base = git("rev-parse", "HEAD")
            for path, crates, expected in (("other.rs", None, False), ("Cargo.lock", None, True),
                                           ("Cargo.lock", ["norn-ir"], False),
                                           ("crates/norn-cell/src/analytics/a.rs", ["norn-cell"], True)):
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(str(crates))
                git("add", ".")
                git("commit", "-qm", "change")
                plan = affected.Plan(TASKS, [], {"rust:features"}, set(), root=root)
                with mock.patch.dict(os.environ, NORN_CI_FEATURES_MODE="pr", NORN_CI_BASE=base), \
                        mock.patch.object(plan, "crates", return_value=crates):
                    plan.prune_empty_features()
                    self.assertEqual(plan.groups(), ["native-2"] if expected else [])
                base = git("rev-parse", "HEAD")

    def test_features_mode_inputs_isolate_pr_and_full_cache_keys(self):
        root_moon = yaml.safe_load((affected.REPO / "moon.yml").read_text(encoding="utf-8"))
        inputs = root_moon["tasks"]["features"]["inputs"]
        self.assertIn("$NORN_CI_FEATURES_MODE", inputs)
        self.assertIn("$NORN_FEATURES_KEY", inputs)
        self.assertNotIn("$NORN_CI_BASE", inputs)
        self.assertNotIn("$GITHUB_EVENT_NAME", inputs)

    def test_docs_and_full_features_run_in_nightly_not_pr_checks(self):
        scripts_tasks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text(encoding="utf-8"))["tasks"]
        checks_deps = scripts_tasks["checks"]["deps"]
        for target in ("rust:clippy", "guard:clippy", "wasm:target", "wasm:demo", "wasm:compare-checker", "wasm:compare-cell",
                       "authoring:suite", "authoring:dev-host", "~:clients"):
            self.assertIn(target, checks_deps)
        for target in ("rust:doc", "guard:doc", "rust:doctest", "guard:doctest"):
            self.assertNotIn(target, checks_deps)
        self.assertEqual(scripts_tasks["docs"]["deps"], ["rust:doc", "guard:doc", "rust:doctest", "guard:doctest"])
        self.assertIn("docs", affected.EXPLICIT_GROUPS)
        self.assertNotIn("docs", affected.GROUPS)
        self.assertEqual(self.jobs["test"]["env"]["NORN_CI_FEATURES_MODE"], "pr")
        nightly = yaml.safe_load((affected.REPO / ".github/workflows/nightly.yml").read_text(encoding="utf-8"))["jobs"]
        self.assertIn("docs", nightly["group"]["strategy"]["matrix"]["task"])
        self.assertEqual(nightly["group"]["env"]["NORN_CI_FEATURES_MODE"], "full")

    def _build_nightly_harness(self, root):
        import tarfile

        tgz = root / "spock.tgz"
        with tarfile.open(tgz, "w:gz") as bundle:
            payload = b"#!/bin/sh\necho spock 0.17.0\n"
            info = tarfile.TarInfo("spock")
            info.size, info.mode = len(payload), 0o755
            bundle.addfile(info, io.BytesIO(payload))

        def stub(subdir, name, body):
            path = root / subdir / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("#!/bin/bash\nset -eu\n" + body + "\n")
            path.chmod(0o755)

        stub("bin-spock", "curl", """fail=0; out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in
    --fail) fail=1 ;;
    -o|--output) out=$2; shift ;;
    --output=*) out=${1#*=} ;;
    -o*) out=${1#-o} ;;
    --retry|--retry-delay|--max-time|--connect-timeout) shift ;;
    --*) ;;
    -*) case "$1" in *f*) fail=1 ;; esac ;;
    http://*|https://*) url=$1 ;;
  esac
  shift
done
[ "$fail" -eq 1 ] && [ -n "$out" ] && [ -n "$url" ] || exit 91
printf '%s\\n%s\\n' "$url" "$out" > "$CURL_LOG"
cp "$SPOCK_TGZ" "$out" """)
        stub("bin-sha", "sha256sum", """check=0; file=""
for arg in "$@"; do
  case "$arg" in -c|--check) check=1 ;; -) file="" ;; -*) ;; *) file=$arg ;; esac
done
[ "$check" -eq 1 ] || exit 92
if [ -n "$file" ]; then cat "$file" > "$SHA_LOG"; else cat > "$SHA_LOG"; fi""")
        stub("bin-replay", "git", 'printf "%s\\n" "$FAKE_HEAD"')
        stub("bin-replay", "jq", 'cat >/dev/null\n[[ " $* " == *" .target_directory "* ]] || exit 94\nprintf "%s\\n" "$FAKE_TARGET"')
        stub("bin-replay", "cargo", """IFS=$'\\x1f'; printf '%s\\n' "$*" >> "$CARGO_LOG"
case "${1:-}" in metadata) printf '{"target_directory":"%s"}\\n' "$FAKE_TARGET" ;; run) printf '{"cmd":"%s"}\\n' "$*" ;; build) ;; *) exit 93 ;; esac""")
        stub("bin-replay", "node", """IFS=$'\\x1f'; printf '%s\\n' "$*" >> "$NODE_LOG"
script=${1:-}; script=${script#./}
[ -n "${FAIL_NODE:-}" ] && { [ "$script" = "$FAIL_NODE" ] || [ "$script:${2:-}" = "$FAIL_NODE" ]; } && exit 19 || true""")
        return {
            "root": root, "tgz": str(tgz), "cache": {},
            "bin_spock": str(root / "bin-spock"), "bin_sha": str(root / "bin-sha"), "bin_replay": str(root / "bin-replay"),
        }

    def _assert_nightly_contract(self, jobs, harness):
        import re

        def norm_expr(expr):
            if expr is None:
                return None
            if isinstance(expr, bool):
                return "true" if expr else "false"
            text = str(expr).strip()
            if text.startswith("${{") and text.endswith("}}"):
                text = text[3:-2].strip()
            return re.sub(r"\s+", " ", text).replace('"', "'")

        def require_active(node, label, allowed=(None, "true")):
            coe = node.get("continue-on-error")
            self.assertTrue(
                coe is None or coe is False or (isinstance(coe, str) and norm_expr(coe) == "false"),
                f"{label}: continue-on-error must be disabled ({coe!r})",
            )
            self.assertIn(norm_expr(node.get("if")), allowed, f"{label}: unexpected if {node.get('if')!r}")

        def active_lines(script):
            joined = re.sub(r"\\\n[ \t]*", " ", script)
            return [re.sub(r"\s+", " ", line).strip() for line in joined.splitlines()
                    if line.strip() and not line.lstrip().startswith("#")]

        def only_step(steps, pred, label):
            matches = [(i, s) for i, s in enumerate(steps) if pred(s)]
            self.assertEqual(len(matches), 1, f"expected 1 {label} step, found {len(matches)}")
            return matches[0]

        def cached(key, fn):
            cache = harness["cache"]
            if key not in cache:
                try:
                    cache[key] = (True, fn())
                except AssertionError as err:
                    cache[key] = (False, str(err))
            ok, value = cache[key]
            if not ok:
                self.fail(value)
            return value

        def check_spock_install(script, label):
            def run():
                with tempfile.TemporaryDirectory(dir=harness["root"]) as run_dir:
                    base = Path(run_dir)
                    r1, r2 = base / "fail-closed", base / "pinned"
                    r1.mkdir()
                    r2.mkdir()
                    curl_log, sha_log = base / "curl.log", base / "sha.log"
                    bad = subprocess.run(
                        ["/bin/bash", "-c", script], cwd=base, capture_output=True, text=True,
                        env={"PATH": os.pathsep.join([harness["bin_spock"], os.defpath]),
                             "RUNNER_TEMP": str(r1), "CURL_LOG": str(curl_log), "SPOCK_TGZ": harness["tgz"]},
                    )
                    self.assertNotEqual(bad.returncode, 0, f"{label}: tampered spock download must fail")
                    self.assertFalse((r1 / "spock/spock").exists(), f"{label}: tampered spock must not extract")
                    curl_log.unlink(missing_ok=True)
                    ok = subprocess.run(
                        ["/bin/bash", "-c", script], cwd=base, capture_output=True, text=True,
                        env={"PATH": os.pathsep.join([harness["bin_sha"], harness["bin_spock"], os.defpath]),
                             "RUNNER_TEMP": str(r2), "CURL_LOG": str(curl_log), "SHA_LOG": str(sha_log), "SPOCK_TGZ": harness["tgz"]},
                    )
                    self.assertEqual(ok.returncode, 0, f"{label}: install failed: {ok.stderr}")
                    self.assertTrue(curl_log.is_file() and sha_log.is_file(), f"{label}: missing curl or sha256sum")
                    url, out_path = curl_log.read_text().splitlines()
                    self.assertRegex(
                        url, r"^https://github\.com/leostera/spock/releases/download/v\d+\.\d+\.\d+/spock-x86_64-unknown-linux-musl\.tar\.gz$",
                    )
                    parts = sha_log.read_text().strip().split()
                    self.assertEqual(len(parts), 2, f"{label}: malformed checksum line {parts!r}")
                    self.assertRegex(parts[0], r"^[0-9a-f]{64}$")
                    self.assertEqual(Path(parts[1]).resolve(), Path(out_path).resolve())
                    self.assertTrue((r2 / "spock/spock").is_file(), f"{label}: spock binary not extracted")
                    return url, parts[0]

            return cached(("spock", script), run)

        def run_replay(script, head, fail_node=""):
            with tempfile.TemporaryDirectory(dir=harness["root"]) as run_dir:
                base = Path(run_dir)
                rtemp, target = base / "runner-temp", base / "target"
                rtemp.mkdir()
                node_log, cargo_log = base / "node.log", base / "cargo.log"
                sha = "a" * 40
                res = subprocess.run(
                    ["/bin/bash", "-c", script], cwd=base, capture_output=True, text=True,
                    env={"PATH": os.pathsep.join([harness["bin_replay"], os.defpath]),
                         "RUNNER_TEMP": str(rtemp), "GITHUB_SHA": sha, "FAKE_HEAD": head,
                         "FAKE_TARGET": str(target), "NODE_LOG": str(node_log),
                         "CARGO_LOG": str(cargo_log), "FAIL_NODE": fail_node},
                )
                nodes = [line.split("\x1f") for line in node_log.read_text().splitlines()] if node_log.exists() else []
                for call in nodes:
                    if call:
                        call[0] = call[0].removeprefix("./")
                cargos = [line.split("\x1f") for line in cargo_log.read_text().splitlines()] if cargo_log.exists() else []
                return res, nodes, cargos, str(rtemp), str(target), sha

        def check_native_replay(script):
            def run():
                sha = "a" * 40
                res, nodes, cargos, rtemp, target, _ = run_replay(script, sha)
                self.assertEqual(res.returncode, 0, f"native replay failed: {res.stderr}")
                out, spock_bin, pack_bin = f"{rtemp}/native-protocols", f"{rtemp}/spock/spock", f"{target}/debug/examples/pack_admission"
                expected_nodes = [
                    ["formal/spock/native.mjs", "capture", out, sha, spock_bin],
                    ["formal/spock/native.mjs", "replay", out, sha, spock_bin],
                    ["formal/spock/reconciliation.mjs", "capture", out, sha, spock_bin, pack_bin],
                    ["formal/spock/reconciliation.mjs", "replay", out, sha, spock_bin, pack_bin],
                ]
                for call in expected_nodes:
                    self.assertIn(call, nodes, f"missing replay invocation {call!r}")
                self.assertLess(nodes.index(expected_nodes[0]), nodes.index(expected_nodes[1]))
                self.assertLess(nodes.index(expected_nodes[2]), nodes.index(expected_nodes[3]))
                self.assertTrue(any(c[:1] == ["run"] and "--locked" in c and "commitment_trace" in c and "norn-cell" in c for c in cargos))
                for seed in ("1", "2"):
                    self.assertTrue(any(c[:1] == ["run"] and "--locked" in c and "protocol_trace" in c and "norn-cell" in c and seed in c for c in cargos))
                self.assertTrue(any(c[:1] == ["build"] and "--locked" in c and "pack_admission" in c and "norn-checker-wasm" in c for c in cargos))
                for fail_node in ("formal/spock/native.mjs:replay", "formal/spock/reconciliation.mjs:capture"):
                    failed, *_ = run_replay(script, sha, fail_node)
                    self.assertEqual(failed.returncode, 19, f"replay swallowed {fail_node} (rc={failed.returncode})")
                mismatch, *_ = run_replay(script, "b" * 40)
                self.assertNotEqual(mismatch.returncode, 0, "replay accepted mismatched HEAD")

            cached(("replay", script), run)

        def check_validate_traces(script):
            def run():
                sha = "a" * 40
                res, nodes, _, rtemp, _, _ = run_replay(script, sha)
                self.assertEqual(res.returncode, 0, f"validate_traces failed: {res.stderr}")
                self.assertTrue(any(
                    c[:1] == ["formal/spock/validate_traces.mjs"] and "--self-test" in c and "--require-spock" in c
                    and "--spock" in c and c.index("--spock") + 1 < len(c) and c[c.index("--spock") + 1] == f"{rtemp}/spock/spock"
                    for c in nodes
                ))
                failed, *_ = run_replay(script, sha, "formal/spock/validate_traces.mjs")
                self.assertEqual(failed.returncode, 19, "validate_traces swallowed failure")

            cached(("validate", script), run)

        def check_nightly_aggregate(script, env_exprs, needs):
            key = ("aggregate", script, tuple(sorted((k, str(v)) for k, v in env_exprs.items())), tuple(sorted(needs)))

            def run():
                def exec_gate(outcomes):
                    env = {"PATH": os.defpath}
                    for name, raw in env_exprs.items():
                        match = re.fullmatch(r"\$\{\{\s*needs\.([a-zA-Z0-9_-]+)\.result\s*\}\}", str(raw).strip())
                        env[name] = outcomes.get(match.group(1), "skipped") if match else str(raw)
                    return subprocess.run(["/bin/bash", "-c", script], env=env, capture_output=True, text=True)

                all_ok = {job: "success" for job in needs}
                self.assertEqual(exec_gate(all_ok).returncode, 0, "nightly aggregate rejected all-success")
                for req in ("deep-property-dst", "spock-protocols"):
                    for bad in ("failure", "skipped", "cancelled"):
                        self.assertNotEqual(exec_gate({**all_ok, req: bad}).returncode, 0, f"nightly aggregate accepted {req}={bad}")
                self.assertNotEqual(exec_gate({**all_ok, "mutants-kernel-authz": "failure"}).returncode, 0)

            cached(key, run)

        main_ifs = {None, "true", "github.ref == 'refs/heads/main'", "'refs/heads/main' == github.ref"}

        def suite_ifs(s):
            return {f"matrix.suite == '{s}'", f"'{s}' == matrix.suite"}

        def and_ifs(a, b):
            return {f"{x} && {y}" for x in a for y in b} | {f"{y} && {x}" for x in a for y in b}

        upload_ifs = and_ifs({"always()"}, suite_ifs("deep-property-dst"))
        nightly_ifs = and_ifs({"always()"}, {"github.ref == 'refs/heads/main'", "'refs/heads/main' == github.ref"})

        for required_job in ("deep-property-dst", "spock-protocols", "mutants-kernel-authz", "nightly"):
            self.assertIn(required_job, jobs)

        deep = jobs["deep-property-dst"]
        require_active(deep, "deep-property-dst", main_ifs)
        self.assertFalse(deep.get("strategy", {}).get("fail-fast", True))
        self.assertCountEqual(deep.get("strategy", {}).get("matrix", {}).get("suite", []), ["deep-property-dst", "vopr"])
        deep_steps = deep.get("steps", [])

        spock_idx, deep_spock_step = only_step(
            deep_steps, lambda s: "spock" in s.get("run", "") and "native.mjs" not in s.get("run", "") and "reconciliation.mjs" not in s.get("run", ""),
            "deep-property-dst spock install",
        )
        require_active(deep_spock_step, "deep-property-dst spock install", suite_ifs("deep-property-dst"))
        replay_idx, replay_step = only_step(
            deep_steps, lambda s: "native.mjs" in s.get("run", "") or "reconciliation.mjs" in s.get("run", ""), "native replay",
        )
        require_active(replay_step, "native replay", suite_ifs("deep-property-dst"))
        self.assertLess(spock_idx, replay_idx)
        upload_idx, upload_step = only_step(
            deep_steps, lambda s: s.get("uses", "").startswith("actions/upload-artifact@") and "native-protocols" in str(s.get("with", {}).get("path", "")),
            "native-protocols upload",
        )
        require_active(upload_step, "native-protocols upload", upload_ifs)
        self.assertLess(replay_idx, upload_idx)
        self.assertEqual(upload_step.get("with", {}).get("if-no-files-found"), "error")

        for suite, selector in (("deep-property-dst", "cell_host"), ("vopr", "vopr_nightly_2000_seed_sweep")):
            _, sweep_step = only_step(
                deep_steps, lambda s, sel=selector: any(sel in line for line in active_lines(s.get("run", ""))), f"{suite} sweep",
            )
            require_active(sweep_step, f"{suite} sweep", suite_ifs(suite))
            self.assertTrue(any("--no-tests fail" in line for line in active_lines(sweep_step["run"])))

        mutants = jobs["mutants-kernel-authz"]
        require_active(mutants, "mutants-kernel-authz", main_ifs)
        _, mutants_step = only_step(
            mutants.get("steps", []), lambda s: any("cargo mutants" in line for line in active_lines(s.get("run", ""))), "mutants-kernel-authz",
        )
        require_active(mutants_step, "mutants-kernel-authz step")
        mutants_cmd = "\n".join(active_lines(mutants_step["run"]))
        for package in ("norn-kernel", "norn-cell", "norn-authz"):
            self.assertIn(f"--test-package {package}", mutants_cmd)

        proto = jobs["spock-protocols"]
        require_active(proto, "spock-protocols", main_ifs)
        proto_steps = proto.get("steps", [])
        proto_spock_idx, proto_spock_step = only_step(
            proto_steps, lambda s: "spock" in s.get("run", "") and "validate_traces.mjs" not in s.get("run", "") and "prove" not in s.get("run", ""),
            "spock-protocols spock install",
        )
        require_active(proto_spock_step, "spock-protocols spock install")
        val_idx, val_step = only_step(proto_steps, lambda s: "validate_traces.mjs" in s.get("run", ""), "spock-protocols validate_traces")
        require_active(val_step, "spock-protocols validate_traces")
        self.assertLess(proto_spock_idx, val_idx)
        prove_idx, prove_step = only_step(
            proto_steps, lambda s: "prove" in s.get("run", "") and "spock" in s.get("run", ""), "spock-protocols proof",
        )
        require_active(prove_step, "spock-protocols proof")
        self.assertLess(proto_spock_idx, prove_idx)

        nightly = jobs["nightly"]
        require_active(nightly, "nightly", nightly_ifs)
        needs = [nightly["needs"]] if isinstance(nightly.get("needs"), str) else list(nightly.get("needs", []))
        for req in ("deep-property-dst", "spock-protocols", "mutants-kernel-authz"):
            self.assertIn(req, needs)
        _, gate_step = only_step(nightly.get("steps", []), lambda s: "run" in s, "nightly aggregate")
        require_active(gate_step, "nightly aggregate step")

        deep_spock = check_spock_install(deep_spock_step["run"], "deep-property-dst")
        self.assertEqual(check_spock_install(proto_spock_step["run"], "spock-protocols"), deep_spock)
        check_native_replay(replay_step["run"])
        check_validate_traces(val_step["run"])
        check_nightly_aggregate(gate_step["run"], gate_step.get("env") or {}, needs)

    def test_nightly_sweeps_are_independent_and_required(self):
        import copy

        jobs = yaml.safe_load((affected.REPO / ".github/workflows/nightly.yml").read_text())["jobs"]

        def find_step(doc, job, needle):
            return next(s for s in doc[job]["steps"] if needle in s.get("run", "") or needle in s.get("uses", ""))

        def apply_mutation(doc, op, *spec):
            if op == "drop":
                job, needle = spec
                doc[job]["steps"] = [s for s in doc[job]["steps"] if needle not in s.get("run", "") and needle not in s.get("uses", "")]
            elif op == "move_end":
                job, needle = spec
                idx = next(i for i, s in enumerate(doc[job]["steps"]) if needle in s.get("run", ""))
                doc[job]["steps"].append(doc[job]["steps"].pop(idx))
            elif op == "set":
                job, needle, key, value = spec
                (doc[job] if needle is None else find_step(doc, job, needle))[key] = value
            elif op == "sub":
                job, needle, old, new = spec
                target = find_step(doc, job, needle)
                self.assertIn(old, target["run"])
                target["run"] = target["run"].replace(old, new, 1)
            elif op == "drop_need":
                doc[spec[0]]["needs"].remove(spec[1])
            elif op == "drop_env":
                find_step(doc, spec[0], spec[1])["env"].pop(spec[2])

        with tempfile.TemporaryDirectory() as tmp:
            harness = self._build_nightly_harness(Path(tmp))
            self._assert_nightly_contract(jobs, harness)

            # Harmless formatting changes (names, quotes, spacing, loop vs unrolled, env rename) must pass.
            formatted = copy.deepcopy(jobs)
            find_step(formatted, "deep-property-dst", "spock.tgz").update(
                name="Fetch Spock binary", **{"if": ' ${{  "deep-property-dst" == matrix.suite  }} ', "continue-on-error": "false"},
                run=(
                    "# pinned spock install\nset -euo pipefail\nspock_dir=\"$RUNNER_TEMP/spock\"\nmkdir -p \"$spock_dir\"\n"
                    "curl --fail --silent --show-error --location --retry 3 \\\n"
                    "  \"https://github.com/leostera/spock/releases/download/v0.17.0/spock-x86_64-unknown-linux-musl.tar.gz\" \\\n"
                    "  --output \"$spock_dir/spock.tgz\"\n"
                    "printf '%s  %s\\n' \"aca0698b14b9d3db33cedf60f9babd191cc1ec5ba91b149e6b2bdf4467de8cdf\" \"$spock_dir/spock.tgz\" | sha256sum --check --status\n"
                    "tar -xzf \"$spock_dir/spock.tgz\" -C \"$spock_dir\" spock\n"
                ),
            )
            find_step(formatted, "deep-property-dst", "native.mjs").update(
                name="Replay native histories", **{"if": '${{ matrix.suite == "deep-property-dst" }}'},
            )
            apply_mutation(
                formatted, "sub", "deep-property-dst", "native.mjs",
                'node formal/spock/native.mjs capture "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"\n'
                'node formal/spock/native.mjs replay "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"',
                'for mode in capture replay; do\n  node ./formal/spock/native.mjs "$mode" "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"\ndone',
            )
            apply_mutation(
                formatted, "sub", "deep-property-dst", "native.mjs",
                'for mode in capture replay; do\n'
                '  node formal/spock/reconciliation.mjs "$mode" "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock" "$target/debug/examples/pack_admission"\n'
                'done',
                'node formal/spock/reconciliation.mjs capture "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock" "$target/debug/examples/pack_admission"\n'
                'node formal/spock/reconciliation.mjs replay "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock" "$target/debug/examples/pack_admission"',
            )
            formatted["nightly"]["if"] = '${{ github.ref == "refs/heads/main" && always() }}'
            gate = formatted["nightly"]["steps"][0]
            gate["env"]["SPOCK_OUTCOME"] = gate["env"].pop("SPOCK_RESULT")
            gate["run"] = gate["run"].replace("SPOCK_RESULT", "SPOCK_OUTCOME")
            self._assert_nightly_contract(formatted, harness)

            mutations = (
                ("drop deep spock install", "drop", "deep-property-dst", "spock.tgz"),
                ("drop native replay", "drop", "deep-property-dst", "native.mjs"),
                ("drop native upload", "drop", "deep-property-dst", "upload-artifact"),
                ("drop deep dst sweep", "drop", "deep-property-dst", "cell_host"),
                ("drop vopr sweep", "drop", "deep-property-dst", "vopr_nightly_2000_seed_sweep"),
                ("drop spock-protocols install", "drop", "spock-protocols", "spock.tgz"),
                ("drop validate_traces", "drop", "spock-protocols", "validate_traces.mjs"),
                ("drop spock-protocols prove", "drop", "spock-protocols", "prove_protocol"),
                ("drop nightly aggregate step", "drop", "nightly", "SPOCK_RESULT"),
                ("spock install after replay", "move_end", "deep-property-dst", "spock.tgz"),
                ("if:false on replay", "set", "deep-property-dst", "native.mjs", "if", False),
                ("if:${{ false }} on validate_traces", "set", "spock-protocols", "validate_traces.mjs", "if", "${{ false }}"),
                ("if && false on deep spock install", "set", "deep-property-dst", "spock.tgz", "if", "matrix.suite == 'deep-property-dst' && false"),
                ("wrong suite on replay", "set", "deep-property-dst", "native.mjs", "if", "matrix.suite == 'vopr'"),
                ("if:false on spock-protocols job", "set", "spock-protocols", None, "if", False),
                ("if:false on nightly aggregate step", "set", "nightly", "SPOCK_RESULT", "if", "false"),
                ("continue-on-error on replay", "set", "deep-property-dst", "native.mjs", "continue-on-error", True),
                ("continue-on-error expr on spock install", "set", "deep-property-dst", "spock.tgz", "continue-on-error", "${{ true }}"),
                ("continue-on-error on vopr", "set", "deep-property-dst", "vopr_nightly_2000_seed_sweep", "continue-on-error", True),
                ("continue-on-error on spock-protocols job", "set", "spock-protocols", None, "continue-on-error", True),
                ("continue-on-error on nightly aggregate", "set", "nightly", "SPOCK_RESULT", "continue-on-error", True),
                ("missing native.mjs replay", "sub", "deep-property-dst", "native.mjs",
                 'node formal/spock/native.mjs replay "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"', ""),
                ("commented native.mjs replay", "sub", "deep-property-dst", "native.mjs",
                 "node formal/spock/native.mjs replay", "# node formal/spock/native.mjs replay"),
                ("swallowed native.mjs replay failure", "sub", "deep-property-dst", "native.mjs",
                 'node formal/spock/native.mjs replay "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"',
                 'node formal/spock/native.mjs replay "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock" || true'),
                ("missing native.mjs capture", "sub", "deep-property-dst", "native.mjs",
                 'node formal/spock/native.mjs capture "$out" "$GITHUB_SHA" "$RUNNER_TEMP/spock/spock"', ""),
                ("missing reconciliation.mjs capture", "sub", "deep-property-dst", "native.mjs",
                 "for mode in capture replay; do", "for mode in replay; do"),
                ("missing reconciliation.mjs replay", "sub", "deep-property-dst", "native.mjs",
                 "for mode in capture replay; do", "for mode in capture; do"),
                ("swallowed reconciliation.mjs failure", "sub", "deep-property-dst", "native.mjs",
                 '"$target/debug/examples/pack_admission"', '"$target/debug/examples/pack_admission" || true'),
                ("spock install drops sha256sum", "sub", "deep-property-dst", "spock.tgz", "| sha256sum -c -", "| cat >/dev/null"),
                ("spock install drops pipefail", "sub", "deep-property-dst", "spock.tgz", "set -euo pipefail", "set -u"),
                ("spock install bad digest", "sub", "deep-property-dst", "spock.tgz",
                 "aca0698b14b9d3db33cedf60f9babd191cc1ec5ba91b149e6b2bdf4467de8cdf", "not-a-sha256"),
                ("spock install unpinned url", "sub", "deep-property-dst", "spock.tgz",
                 "releases/download/v0.17.0/", "releases/latest/download/"),
                ("spock install drops curl -f", "sub", "deep-property-dst", "spock.tgz", "curl -fsSL", "curl -sSL"),
                ("spock install drops tar extract", "sub", "deep-property-dst", "spock.tgz",
                 'tar -xzf "$dir/spock.tgz" -C "$dir" spock', "true"),
                ("spock-protocols install drops sha256sum", "sub", "spock-protocols", "spock.tgz", "| sha256sum -c -", "| cat >/dev/null"),
                ("spock-protocols drops --require-spock", "sub", "spock-protocols", "validate_traces.mjs", " --require-spock", ""),
                ("nightly needs drops spock-protocols", "drop_need", "nightly", "spock-protocols"),
                ("nightly env drops SPOCK_RESULT", "drop_env", "nightly", "SPOCK_RESULT", "SPOCK_RESULT"),
                ("nightly loop drops spock-protocols", "sub", "nightly", "SPOCK_RESULT", '"spock-protocols:$SPOCK_RESULT" \\', ""),
                ("nightly allows skipped spock-protocols", "sub", "nightly", "SPOCK_RESULT",
                 '[ "$result" != success ]', '[ "$result" != success ] && [ "$result" != skipped ]'),
                ("nightly drops always()", "set", "nightly", None, "if", "${{ github.ref == 'refs/heads/main' }}"),
            )
            for name, op, *spec in mutations:
                with self.subTest(mutation=name):
                    mutated = copy.deepcopy(jobs)
                    apply_mutation(mutated, op, *spec)
                    with self.assertRaises(AssertionError, msg=f"mutation {name!r} was not rejected"):
                        self._assert_nightly_contract(mutated, harness)

    def test_nightly_requires_both_constant_read_token_kills(self):
        jobs = yaml.safe_load((affected.REPO / ".github/workflows/nightly.yml").read_text())["jobs"]
        steps = jobs["mutants-kernel-authz"]["steps"]
        check, = (s["run"] for s in steps if "caught.txt" in s.get("run", ""))
        with tempfile.TemporaryDirectory() as root:
            report = Path(root) / "mutants/mutants.out/caught.txt"
            report.parent.mkdir(parents=True)
            for values in ((), ("true",), ("false",), ("true", "false")):
                report.write_text("".join(
                    f"crates/norn-kernel/src/read_token_check.rs:104:5: replace validate_read_token -> bool with {v}\n"
                    for v in values
                ))
                result = subprocess.run(["bash", "-c", check], env={"RUNNER_TEMP": root}, capture_output=True)
                self.assertEqual(result.returncode, 0 if len(values) == 2 else 1, values)

    def test_analytics_checks_target_the_engine_daemon_and_compatibility_suites(self):
        script = (affected.REPO / "scripts/ci/duckdb.sh").read_text()
        self.assertIn("-p norn-cell-do --features datafusion --bin norn-olapd", script)
        engine, compatibility = script.split('"${nextest[@]}" run ')[1:]
        self.assertIn("-p norn-olap-datafusion --lib", engine)
        self.assertIn("test(/^datafusion::/)", engine)
        self.assertIn("-p norn-cell --features duckdb --lib --test suites", compatibility)
        for command in (engine, compatibility):
            self.assertIn("--no-tests fail", command)

    def test_interop_overlaps_downloads_and_checks_cached_and_extracted_bytes(self):
        importer = _sibling("erpnext_runtime", affected.REPO / "scripts/importers")
        tasks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text())["tasks"]
        self.assertIn("~:interop-fixtures", tasks["fixtures"]["deps"])
        self.assertEqual(tasks["fixtures"]["command"], "bash scripts/ci/fixtures.sh --core-only")
        self.assertFalse(tasks["interop-fixtures"]["options"]["cache"])
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("member", b"fixture")
        data = {"one.ttl": b"schema", "two.zip": archive.getvalue()}
        members = {"member": hashlib.sha256(b"fixture").hexdigest()}
        pins = {
            "one.ttl": {"url": "one.ttl", "sha256": hashlib.sha256(data["one.ttl"]).hexdigest()},
            "two.zip": {"url": "two.zip", "sha256": hashlib.sha256(data["two.zip"]).hexdigest(),
                        "extractTo": "corpus", "members": members},
        }
        barrier = threading.Barrier(2)

        def fetch(name, accept):
            self.assertEqual(accept == "text/turtle", name.endswith(".ttl"))
            barrier.wait(timeout=5)
            return data[name]

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            lock = repo / "scripts/importers/erpnext-runtime.lock.json"
            lock.parent.mkdir(parents=True)
            lock.write_text(json.dumps({"interop": pins}))
            cache = root / "cache"
            with mock.patch.object(importer, "ROOT", repo), \
                    mock.patch.dict(os.environ, NORN_INTEROP_CACHE=str(cache)):
                with mock.patch.object(importer, "fetch", side_effect=fetch):
                    importer.acquire_interop(root)
                self.assertEqual((root / "corpus/member").read_bytes(), b"fixture")
                with mock.patch.object(importer, "fetch", side_effect=AssertionError("unexpected download")):
                    importer.acquire_interop(root)
                    members["member"] = "0" * 64
                    lock.write_text(json.dumps({"interop": pins}))
                    with self.assertRaisesRegex(ValueError, "member digest mismatch"):
                        importer.acquire_interop(root)
                (cache / "one.ttl").write_bytes(b"corrupt")
                with mock.patch.object(importer, "fetch", return_value=b"wrong"):
                    with self.assertRaisesRegex(ValueError, "interop digest mismatch"):
                        importer.acquire_interop(root)
                self.assertEqual((root / "one.ttl").read_bytes(), b"schema")

    def test_native_consumers_validate_private_fixtures_before_running(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "workspace"
            for name in ("ci/task-env.sh", "ci/rust-nextest.sh", "ci/features.sh", "importers/erpnext_runtime.py"):
                dest = root / "scripts" / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(affected.REPO / "scripts" / name, dest)
            (root / "scripts/ci/affected.py").write_text('print("--workspace")')
            cargo = root / "cargo"
            cargo.write_text("""#!/bin/bash
if [[ $2 == --version ]]; then echo 'cargo-nextest 0.9.152 test'; exit; fi
[[ $(cat "$NORN_UPSTREAM_FIXTURE_DIR/sample") == verified ]] || exit 29
echo "$NORN_UPSTREAM_FIXTURE_DIR" >> ran
""")
            cargo.chmod(0o755)
            pin = {"url": "data:,verified", "sha256": hashlib.sha256(b"verified").hexdigest()}
            lock = root / "scripts/importers/erpnext-runtime.lock.json"
            env = dict(PATH=os.pathsep.join([str(root), os.defpath]), RUNNER_TEMP=tmp,
                       NORN_CI_CRATES="norn-ir", NORN_CI_FEATURES_MODE="full")
            commands = (["bash", "scripts/ci/rust-nextest.sh", "shard-1"],
                        ["bash", "scripts/ci/rust-nextest.sh", "shard-2"],
                        ["bash", "scripts/ci/features.sh"])
            for command in commands:
                lock.write_text(json.dumps({"interop": {"sample": pin}}))
                subprocess.run(command, cwd=root, env=env, check=True, capture_output=True)
                pin["url"] = "data:,invalid"
            paths = (root / "ran").read_text().splitlines()
            self.assertEqual(len(set(paths)), 3)
            self.assertTrue(all(not Path(path).exists() for path in paths))
            (Path(tmp) / "norn-interop-cache/sample").write_bytes(b"corrupt")
            for command in commands:
                failed = subprocess.run(command, cwd=root, env=env, capture_output=True)
                self.assertNotEqual(failed.returncode, 0)
                self.assertIn(b"pinned interop digest mismatch", failed.stderr)
            self.assertEqual((root / "ran").read_text().splitlines(), paths)

    def test_native_1_runs_runnable_status_after_tests_1(self):
        scripts_tasks = yaml.safe_load((affected.REPO / "scripts/moon.yml").read_text(encoding="utf-8"))["tasks"]
        rust_tasks = yaml.safe_load((affected.REPO / "moon.yml").read_text(encoding="utf-8"))["tasks"]
        native_1 = scripts_tasks["native-1"]
        self.assertEqual(native_1["deps"], ["rust:tests-1", "~:runnable-status"])
        self.assertFalse(native_1["options"]["runDepsInParallel"])
        self.assertEqual(rust_tasks["tests-1"]["command"], "bash scripts/ci/rust-nextest.sh shard-1")
        self.assertEqual(rust_tasks["tests-1"]["deps"], ["~:refresh"])
        report = scripts_tasks["runnable-status"]["command"].split()[-1]
        self.assertEqual(rust_tasks["tests-1"]["outputs"], [report])

    def test_duration_notice_excludes_partial_reruns_and_respects_budget(self):
        step = self.jobs["ci"]["steps"][-1]
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary"
            for attempt, seconds in (("1", 120), ("1", 121), ("2", 500)):
                summary.write_text("")
                result = subprocess.run(
                    ["bash", "-eu", "-c", 'date() { echo "$NOW"; }\n' + step["run"]],
                    env=dict(STARTED="1-1800000000", NOW=str(1800000000 + seconds),
                             GITHUB_RUN_ATTEMPT=attempt, GITHUB_STEP_SUMMARY=str(summary)),
                    check=True, capture_output=True, text=True)
                self.assertEqual("::notice" in result.stdout, attempt == "1" and seconds > 120)
                self.assertEqual(f"{seconds}s" in summary.read_text(), attempt == "1")
            worker = self.jobs["test"]["steps"][-1]
            subprocess.run(["bash", "-eu", "-c", 'date() { echo 1800000075; }\n' + worker["run"]],
                           env=dict(STARTED="1800000000", RUNNER_ENVIRONMENT="self-hosted",
                                    GITHUB_STEP_SUMMARY=str(summary)), check=True)
            self.assertIn("75s on self-hosted", summary.read_text())

    def test_summary_accepts_only_the_expected_matrix_skip(self):
        step = self.jobs["ci"]["steps"][0]
        self.assertEqual(step["env"]["TEST_GROUPS"], "${{ needs.plan.outputs.groups }}")
        for event, plan, core, groups, expected in (
            ("pull_request", "success", "success", "[]", 0),
            ("pull_request", "success", "success", '["checks"]', 1),
            ("pull_request", "success", "failure", "[]", 1),
            ("pull_request", "failure", "skipped", "", 1),
            ("push", "success", "success", "[]", 1),
        ):
            with self.subTest(event=event, plan=plan, core=core, groups=groups):
                result = subprocess.run(
                    ["/bin/bash", "-c", step["run"]],
                    env={"EVENT": event, "DRAFT": "false", "PLAN": plan, "CORE": core,
                         "TEST_GROUPS": groups, "TEST": "skipped", "VERUS": "success", "SPOCK": "success"},
                    capture_output=True, text=True, check=False,
                )
                self.assertEqual(result.returncode, expected, result.stdout)


class MoonCratesTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.write("Cargo.toml", '[workspace]\nmembers = ["crates/a", "crates/b", "crates/c", "vendor/z"]\n')
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nz = { path = "../../vendor/z" }\n')
        self.write("crates/b/Cargo.toml", '[package]\nname = "b"\n[dependencies]\nalias = { package = "a", path = "../a" }\n'
                   '[dev-dependencies]\nc = { path = "../c" }\n')
        self.write("crates/c/Cargo.toml", '[package]\nname = "c"\n[dependencies]\nb = { path = "../b" }\n'
                   '[target.\'cfg(unix)\'.build-dependencies]\na = { path = "../a" }\n')
        self.write("vendor/z/Cargo.toml", '[package]\nname = "z"\n')
        self.write("crates/c/moon.yml", "tasks:\n  x:\n    command: noop\n")
        self.write(".moon/workspace.yml", 'projects:\n  rust: "."\n  cee: "crates/c"\n')

    def tearDown(self):
        self.temporary.cleanup()

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def read(self, path):
        return (self.root / path).read_text()

    def test_lock_edges_follow_the_resolving_workspace(self):
        self.write("Cargo.toml", self.read("Cargo.toml") +
                   '[workspace.dependencies]\nrenamed = { package = "a", path = "crates/a" }\n')
        self.write("crates/b/Cargo.toml", '[package]\nname = "b"\n[dependencies]\nrenamed.workspace = true\n'
                   'opt = { package = "z", path = "../../vendor/z", optional = true }\n'
                   '[dev-dependencies]\nc = { path = "../c" }\n')
        self.write("tools/probe/Cargo.toml", '[workspace]\n[package]\nname = "probe"\n'
                   '[dependencies]\nb = { path = "../../crates/b" }\n')
        def lock(edges):
            return "".join(f'[[package]]\nname = "{name}"\ndependencies = {json.dumps(deps)}\n'
                           for name, deps in edges.items())
        main = dict(a=["z"], b=["a", "z", "c"], c=["a", "b"], z=[])
        self.write("Cargo.lock", lock(main))
        for deps, expected in [(["a 0.1.0"], []), (["a", "z"], []), (["a", "c 1.0.0 (registry+url)"], []),
                               (["a", "c"], ["stale path dependency b -> c"]),
                               ([], ["missing path dependency b -> a"])]:
            self.write("tools/probe/Cargo.lock", lock(dict(probe=["b"], b=deps, a=["z"], z=[])))
            self.assertEqual(moon_crates.lock_drift(self.root), ["tools/probe/Cargo.lock: " + e for e in expected])
        self.write("tools/probe/Cargo.lock", lock(dict(probe=["b"], b=["a"], a=["z"], z=[])))
        self.write("Cargo.lock", lock(dict(main, c=["b"])))
        self.assertEqual(moon_crates.lock_drift(self.root), ["Cargo.lock: missing path dependency c -> a"])

    def test_writes_the_cargo_graph_and_then_needs_nothing(self):
        self.assertEqual(moon_crates.main(["--root", str(self.root), "--check"]), 1)
        self.assertEqual(moon_crates.main(["--root", str(self.root)]), 0)
        self.assertEqual(moon_crates.main(["--root", str(self.root), "--check"]), 0)
        workspace = self.read(".moon/workspace.yml")
        self.assertIn('  a: "crates/a"\n  b: "crates/b"\n', workspace)
        self.assertNotIn('c: "crates/c"', workspace.replace('cee: "crates/c"', ""))
        self.assertNotIn("vendor/z", workspace)
        self.assertIn("tags: [rust-crate]\ndependsOn:\n  - a\nproject:\n  devDependsOn:\n    - cee\n", self.read("crates/b/moon.yml"))
        c = self.read("crates/c/moon.yml")
        self.assertIn("dependsOn:\n  - a\n  - b\n", c)
        self.assertTrue(c.endswith("\ntasks:\n  x:\n    command: noop\n"), c)
        self.assertNotIn("dependsOn", self.read("crates/a/moon.yml"))

    def test_a_cargo_change_is_drift(self):
        moon_crates.main(["--root", str(self.root)])
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dev-dependencies]\nb = { path = "../b" }\n')
        self.assertEqual(moon_crates.main(["--root", str(self.root), "--check"]), 1)

    def test_broken_markers_are_refused(self):
        moon_crates.main(["--root", str(self.root)])
        self.write("crates/a/moon.yml", self.read("crates/a/moon.yml").replace(moon_crates.END, ""))
        self.assertEqual(moon_crates.main(["--root", str(self.root)]), 2)

    def test_generates_scoped_crate_file_groups_in_tasks_all(self):
        self.write("Cargo.toml", '[workspace]\nmembers = ["crates/norn-ir", "crates/norn-cell", "crates/norn-cli"]\n')
        self.write("crates/norn-ir/Cargo.toml", '[package]\nname = "norn-ir"\n')
        self.write("crates/norn-cell/Cargo.toml", '[package]\nname = "norn-cell"\n[dependencies]\nnorn-ir = { path = "../norn-ir" }\n')
        self.write("crates/norn-cli/Cargo.toml", '[package]\nname = "norn-cli"\n[dependencies]\nnorn-cell = { path = "../norn-cell" }\n')
        self.write(".moon/workspace.yml", 'projects:\n  rust: "."\n')
        self.write(".moon/tasks/all.yml", "fileGroups:\n  rust-shared:\n    - '/Cargo.toml'\n")
        self.assertEqual(moon_crates.main(["--root", str(self.root), "--check"]), 1)
        self.assertEqual(moon_crates.main(["--root", str(self.root)]), 0)
        self.assertEqual(moon_crates.main(["--root", str(self.root), "--check"]), 0)
        tasks_all = self.read(".moon/tasks/all.yml")
        self.assertIn('  crates-duckdb:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-ir/**/*"', tasks_all)
        self.assertNotIn('  crates-duckdb:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-cli/**/*"', tasks_all)
        self.assertIn('  crates-runnable-status:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-ir/**/*"', tasks_all)
        self.assertNotIn('  crates-runnable-status:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-cli/**/*"', tasks_all)
        self.assertIn(
            '  crates-rivet:\n'
            '    - "/crates/norn-cell-rivet/**/*"\n'
            '    - "/crates/norn-cell/**/*"\n'
            '    - "/crates/norn-cell/tests/**/*"\n'
            '    - "/crates/norn-ir/**/*"\n'
            '    - "!/crates/norn-cell/tests/**/*.rs"\n'
            '    - "!/crates/norn-ir/tests/**/*"',
            tasks_all,
        )


if __name__ == "__main__":
    unittest.main()
