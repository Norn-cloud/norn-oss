#!/usr/bin/env python3
"""What a pull request's CI runs, from Moon's affected detection.

A pull request (`NORN_CI_SCOPE=affected`) runs the guards in `core` every time, and
otherwise only the Moon tasks its changes affect: Moon compares the merge-base of the base
commit (`NORN_CI_BASE`) and `HEAD`, marks every task whose inputs changed, and walks the
task graph downstream (`moon query tasks --affected --downstream deep`). Merge groups,
pushes to main and manual runs (`NORN_CI_SCOPE=full`) run everything.

Workspace-wide Rust tasks (`CRATE_SCOPED`) narrow further, to crates. Each `crates/*` crate
is a Moon project tagged `rust-crate` whose `dependsOn` mirrors Cargo
(`scripts/ci/moon_crates.py`). The selected crates are those Moon marks affected with
their downstream dependents (`moon query projects --affected --downstream deep`), plus the
crates whose dev-dependencies (`project.devDependsOn`) include one of those. A change to a
shared Rust input outside the crates (the lockfile, Cargo config, vendored or patched
sources, fixtures, generators: `rust:shared`) selects every crate. An isolated change to
a private integration test module targets its package like a test-only fixture.

    affected.py groups          JSON list of the task groups that have work, for the matrix
    affected.py docs-only       "true" iff NORN_CI_SCOPE=affected and every changed file is a Markdown doc
    affected.py targets GROUP   the Moon targets GROUP runs, one per line
    affected.py selection GROUP selected crates on the first line, followed by the group's targets
    affected.py crates          the selected Cargo packages, space-separated ("" = all, "none")
    affected.py cargo-args      Cargo package arguments for NORN_CI_CRATES, one per line
    affected.py report          the plan as Markdown

Each line of `targets` is run by `scripts/ci/moon-group.sh`, which exports `crates` as
`NORN_CI_CRATES` (an input of every `CRATE_SCOPED` task, so a narrowed run never shares a
cache entry with a full one).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import stat
import subprocess
import tomllib
import xml.etree.ElementTree as ET
from functools import cached_property
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GROUPS = ("native-1", "native-2", "checks")
# New checks default to the runtime worker.
CHECKS_LINT = frozenset({"rust:clippy", "guard:clippy", "wasm:target", "norn-ref:check"})
CHECKS_CELL = frozenset({"wasm:demo", "wasm:compare-cell"})


ARCHIVE_SUBSETS = {
    "lint": CHECKS_LINT,
    "cell": CHECKS_CELL | {"wasm:cell", "wasm:cell-conformance", "wasm:cell-oracle", "wasm:demo-build"},
}


def split_cell(targets: list[str]) -> bool:
    # Separate competing native-cargo and oracle-cargo builds. Avoid a
    # second cell package for dev-host unless both locks would serialize.
    demo = "wasm:demo" in targets and bool({"authoring:suite", "scripts:clients", "authoring:dev-host"}.intersection(targets))
    oracles = "wasm:compare-checker" in targets and bool(CHECKS_CELL.intersection(targets))
    return (demo and oracles) if "authoring:dev-host" in targets else (demo or oracles)


# Task groups invoked explicitly (for example by nightly.yml) but excluded from PR matrices.
EXPLICIT_GROUPS = ("duckdb", "docs")
ALWAYS = {"core": ("scripts:secrets", "scripts:guards")}
CORE_GROUP = "scripts:core-checks"
SHARED = "rust:shared"
CRATE_TAG = "rust-crate"
CRATE_SCOPED = frozenset({
    "rust:tests-1", "rust:tests-2",
    "rust:doctest", "rust:clippy", "rust:doc",
})
# Packages required by `scripts:runnable-status` (in `native-1`); every other
# workspace package runs in `rust:tests-2` (`native-2`).
SHARD_1_CRATES = frozenset({"norn-cell", "norn-checker", "norn-ir"})
DOCS_ONLY_EXCLUDED_PREFIXES = (
    "crates/norn-skeleton-guard/",
    "scripts/",
    ".github/",
    ".moon/",
)


def shard_packages(active: set[str], shard: str) -> set[str]:
    """Use the same partition when scheduling jobs and constructing Cargo arguments."""
    if shard == "shard-1":
        return active & SHARD_1_CRATES
    if shard == "shard-2":
        return active - SHARD_1_CRATES
    if shard == "all":
        return active
    raise SystemExit(f"unknown cargo-args shard {shard!r}")


class Plan:
    """The affected tasks and crates of one change, read from Moon once."""

    def __init__(self, tasks: dict, projects: list, affected_tasks: set[str] | None,
                 affected_projects: set[str] | None, root: Path = REPO, *, test_owner: str | None = None):
        self.root = root
        self.tasks = tasks
        self.projects = {project["id"]: project for project in projects}
        self.affected_tasks = affected_tasks
        self.affected_projects = affected_projects
        self.test_owner = test_owner

    @property
    def full(self) -> bool:
        return self.affected_tasks is None

    def deps(self, target: str) -> list[str]:
        project, task = target.split(":", 1)
        return [dep["target"] for dep in self.tasks[project][task].get("deps", [])]

    @cached_property
    def crate_projects(self) -> dict[str, str]:
        """Moon project id -> Cargo package name of every `rust-crate` project."""
        crates = {}
        for project_id, project in self.projects.items():
            if CRATE_TAG in (project["config"].get("tags") or []):
                manifest = self.root / project["source"] / "Cargo.toml"
                with manifest.open("rb") as source:
                    crates[project_id] = tomllib.load(source)["package"]["name"]
        return crates

    def crates(self) -> list[str] | None:
        """The selected Cargo packages, or None for the whole workspace."""
        if self.full:
            return None
        affected_tasks = self.affected_tasks
        affected_projects = self.affected_projects
        assert affected_tasks is not None and affected_projects is not None
        project, task = SHARED.split(":")
        if not self.tasks.get(project, {}).get(task, {}).get("options", {}).get("runInCI", True):
            raise SystemExit(f"{SHARED} must be runInCI, or a shared change could select no crate")
        if SHARED in affected_tasks:
            return None
        crates = self.crate_projects
        reached = {project for project in affected_projects if project in crates}
        # Runtime fixtures outside crates affect their owning test package.
        # Moon reports these as affected tasks but not affected projects.
        tested = reached | {project for project in crates if f"{project}:fixture-inputs" in affected_tasks}
        if self.test_owner is not None:
            tested.add(self.test_owner)
        for project_id in crates:
            metadata = (self.projects[project_id]["config"].get("project") or {}).get("metadata") or {}
            if reached.intersection(metadata.get("devDependsOn") or []):
                tested.add(project_id)
        return sorted(crates[project] for project in tested)

    def targets(self, group: str, *, expand_checks: bool = False) -> list[str]:
        if group in ("native-tests", "native-aux", "checks-lint", "checks-runtime", "checks-cell"):
            if self.full:
                raise SystemExit("PR shards require affected scope")
            if group.startswith("native-"):
                primary = group == "native-tests"
                shard = [target for target in self.targets("native-2") if (target == "rust:tests-2") == primary]
            else:
                checks = self.targets("checks")
                cell = split_cell(checks)
                shard = [target for target in checks if group == (
                    "checks-lint" if target in CHECKS_LINT else
                    "checks-cell" if cell and target in CHECKS_CELL else "checks-runtime"
                )]
            if not shard:
                raise SystemExit(f"planned shard {group} has no selected targets")
            return shard
        if group == "core":
            members = self.deps(CORE_GROUP)
        elif group in GROUPS or group in EXPLICIT_GROUPS:
            members = self.deps(f"scripts:{group}")
        else:
            raise SystemExit(f"unknown task group {group!r}")
        if self.full:
            if expand_checks and group == "checks":
                if not members:
                    raise SystemExit("scripts:checks must have dependencies")
                return members
            return [f"scripts:{group}"]
        affected_tasks = self.affected_tasks
        assert affected_tasks is not None
        fixed = list(ALWAYS.get(group, ()))
        crates = self.crates()
        empty_shards = set()
        if crates is not None:
            for index in (1, 2):
                if not shard_packages(set(crates), f"shard-{index}"):
                    empty_shards.add(f"rust:tests-{index}")
        chosen = [target for target in members if target not in fixed and target not in empty_shards
                  and (target in affected_tasks or not self.has_file_inputs(target))
                  and not (target in CRATE_SCOPED and crates == [])]
        # A ready PR runs the suite on a required worker. Its preparation
        # already runs typecheck (including strict Effect diagnostics). Keep
        # core independent for drafts, direct runs and changed task graphs.
        if (group == "core" and "authoring:typecheck" in chosen
                and os.environ.get("NORN_PR_TESTS_REQUIRED") == "true"
                and "authoring:suite" in self.targets("checks")
                and "authoring:prepare" in self.deps("authoring:suite")
                and "authoring:typecheck" in self.deps("authoring:prepare")):
            chosen.remove("authoring:typecheck")
        return fixed + chosen

    def prune_empty_features(self) -> None:
        if self.affected_tasks is None or "rust:features" not in self.affected_tasks:
            return
        crates = self.crates()
        selection = "" if crates is None else " ".join(crates) or "none"
        decision = subprocess.check_output(
            ["bash", "scripts/ci/features.sh", "--plan"], cwd=self.root, text=True,
            env={**os.environ, "NORN_CI_CRATES": selection},
        ).strip()
        if decision == "skip":
            self.affected_tasks.remove("rust:features")
        elif decision != "run":
            raise SystemExit("invalid feature plan")

    def has_file_inputs(self, target: str) -> bool:
        """A task without file inputs is never affected, so a pull request always runs it."""
        project, task = target.split(":", 1)
        entry = self.tasks[project][task]
        return bool(entry.get("inputFiles") or entry.get("inputGlobs"))

    def groups(self, *, split_checks: bool = False) -> list[str]:
        groups = [group for group in GROUPS if self.targets(group)]
        # Three concurrent Cargo builds compete for the same cores, disk and
        # download budget. Give the primary suite a separate worker only when
        # both auxiliary builds survived feature pruning.
        if split_checks and not self.full and "native-2" in groups:
            if {"rust:tests-2", "rivet-rust:check", "rust:features"}.issubset(self.targets("native-2")):
                index = groups.index("native-2")
                groups[index:index + 1] = ["native-tests", "native-aux"]
        if split_checks and not self.full and "checks" in groups:
            targets = self.targets("checks")
            if CHECKS_LINT.issuperset(targets):
                groups[groups.index("checks")] = "checks-lint"
            elif split_cell(targets):
                groups.remove("checks")
                groups.extend(("checks-runtime", "checks-cell"))
                if CHECKS_LINT.intersection(targets):
                    groups.append("checks-lint")
            elif "wasm:target" in targets and {
                "wasm:demo", "wasm:compare-checker", "wasm:compare-cell",
                "authoring:suite", "authoring:dev-host",
            }.intersection(targets):
                groups.remove("checks")
                groups.extend(("checks-runtime", "checks-lint"))
        return groups


def _moon(*args: str, env: dict[str, str]) -> dict:
    result = subprocess.run(["moon", "query", *args], cwd=REPO, env=env, check=True,
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    return json.loads(result.stdout)


def affected_query_env(environ, tasks: dict) -> dict[str, str]:
    """The environment for Moon's affected query: without any variable a task hashes as an
    input, since Moon marks a task affected whenever one of those is set, so only files decide."""
    inputs = {name for entries in tasks.values() for entry in entries.values()
              for name in entry.get("inputEnv") or []}
    return {key: value for key, value in environ.items() if key not in inputs}


def private_suite_owner(base: str, projects: list, root: Path = REPO) -> str | None:
    """Only narrow edits to one existing direct module of a Cargo integration suite."""
    diff = subprocess.check_output(
        ["git", "diff", "--raw", "--no-renames", "-z", base, "HEAD"], cwd=root)
    match = re.fullmatch(rb":100644 100644 [0-9a-f]+ [0-9a-f]+ M\x00(crates/[\w-]+)/tests/(\w+)\.rs\x00", diff)
    if not match:
        return None
    directory, module = (part.decode("ascii") for part in match.groups())
    owner = next((p for p in projects if p["source"] == directory and
                  CRATE_TAG in (p["config"].get("tags") or [])), None)
    if not owner or module == "suites":
        return None
    suite = root / directory / "tests/suites.rs"
    if not suite.is_file() or suite.is_symlink() or f"mod {module};" not in suite.read_text().splitlines():
        return None
    manifest = tomllib.loads((root / directory / "Cargo.toml").read_text())
    if not any(test.get("path") == "tests/suites.rs" for test in manifest.get("test", [])):
        return None
    # Some crates compile other packages' tests via #[path] or include!.
    # Even comments count as a possible reference. Fall back on grep errors.
    result = subprocess.run([
        "git", "grep", "-q", "-F", "-e", f"{module}.rs", "-e", f"{Path(directory).name}/tests/suites.rs",
        "HEAD", "--", "*.rs", "*Cargo.toml", f":!{directory}/tests/suites.rs",
    ], cwd=root)
    return owner["id"] if result.returncode == 1 else None


def load() -> Plan:
    scope = os.environ.get("NORN_CI_SCOPE", "full")
    if scope not in {"full", "affected"}:
        raise SystemExit(f"NORN_CI_SCOPE must be full or affected, not {scope!r}")
    env = {**os.environ}
    tasks = _moon("tasks", env=env)["tasks"]
    if scope == "full":
        # Full groups run every crate and need only the task graph.
        return Plan(tasks, [], None, None)
    base = os.environ.get("NORN_CI_BASE", "")
    if not base:
        raise SystemExit("NORN_CI_BASE must name the pull request's base commit")
    merge_base = subprocess.run(["git", "merge-base", base, "HEAD"], cwd=REPO, check=True,
                                stdout=subprocess.PIPE, text=True).stdout.strip()
    env = affected_query_env(os.environ, tasks)
    env.update(MOON_BASE=merge_base, MOON_HEAD="HEAD")
    affected_tasks = {target for project, entries in
                      _moon("tasks", "--affected", "--downstream", "deep", env=env)["tasks"].items()
                      for target in (entry["target"] for entry in entries.values())}
    if SHARED in affected_tasks:
        # Shared inputs select the workspace regardless of the project graph.
        return Plan(tasks, [], affected_tasks, set())
    projects = _moon("projects", env=env)["projects"]
    owner = private_suite_owner(merge_base, projects)
    if owner:
        # Keep every selected task and fixture consumer. A private test
        # module cannot change the library linked by downstream crates.
        return Plan(tasks, projects, affected_tasks, set(), test_owner=owner)
    affected_projects = {project["id"] for project in
                         _moon("projects", "--affected", "--downstream", "deep", env=env)["projects"]}
    return Plan(tasks, projects, affected_tasks, affected_projects)


def is_docs_only(paths: list[str] | tuple[str, ...] | set[str]) -> bool:
    """True iff there is at least one changed file and every file is a Markdown doc
    outside guard, script, workflow, and Moon directories."""
    cleaned = [path.strip() for path in paths if path.strip()]
    if not cleaned:
        return False
    for path in cleaned:
        normalized = path.replace("\\", "/")
        while normalized.startswith("./"):
            normalized = normalized[2:]
        if not normalized.endswith(".md"):
            return False
        if normalized.startswith(DOCS_ONLY_EXCLUDED_PREFIXES):
            return False
    return True


def docs_only(root: Path = REPO) -> bool:
    scope = os.environ.get("NORN_CI_SCOPE", "full")
    if scope not in {"full", "affected"}:
        raise SystemExit(f"NORN_CI_SCOPE must be full or affected, not {scope!r}")
    if scope != "affected":
        return False
    base = os.environ.get("NORN_CI_BASE", "")
    if not base:
        raise SystemExit("NORN_CI_BASE must name the pull request's base commit")
    merge_base = subprocess.run(["git", "merge-base", base, "HEAD"], cwd=root, check=True,
                                stdout=subprocess.PIPE, text=True).stdout.strip()
    diff = subprocess.run(["git", "diff", "--name-only", "--no-renames", merge_base, "HEAD"],
                          cwd=root, check=True, stdout=subprocess.PIPE, text=True).stdout
    return is_docs_only(diff.splitlines())


def workspace_packages(root: Path = REPO) -> list[str]:
    with (root / "Cargo.toml").open("rb") as source:
        members = tomllib.load(source)["workspace"]["members"]
    names = []
    for member in members:
        with (root / member / "Cargo.toml").open("rb") as source:
            names.append(tomllib.load(source)["package"]["name"])
    return sorted(names)


def cargo_args(selected: str, root: Path = REPO, shard: str = "all") -> list[str]:
    """`--workspace`, minus every package outside a non-empty NORN_CI_CRATES selection or shard."""
    chosen = selected.split()
    packages = workspace_packages(root)
    unknown = sorted(set(chosen) - set(packages))
    if unknown:
        raise SystemExit(f"NORN_CI_CRATES names packages outside the workspace: {' '.join(unknown)}")
    active = shard_packages(set(chosen or packages), shard)
    if not active:
        return []
    args = ["--workspace"]
    for package in packages:
        if package not in active:
            args += ["--exclude", package]
    return args


def report(plan: Plan, *, split_checks: bool = False) -> str:
    crates = plan.crates()
    lines = ["| group | targets |", "|---|---|"]
    groups = plan.groups(split_checks=True) if split_checks else GROUPS
    for group in ("core", *groups):
        targets = plan.targets(group)
        lines.append(f"| {group} | {' '.join(f'`{t}`' for t in targets) or '(skipped)'} |")
    lines.append("")
    lines.append(f"Crates: {'all' if crates is None else ' '.join(crates) or 'none'}")
    return "\n".join(lines)


def worker_plan(plan: Plan, groups: list[str]) -> str:
    """Transport only the selections for this PR, never cache them across runs."""
    crates = plan.crates()
    return json.dumps({
        "head": os.environ["GITHUB_SHA"], "base": os.environ["NORN_CI_BASE"],
        "crates": "" if crates is None else " ".join(crates) or "none",
        "targets": {group: plan.targets(group) for group in ("core", *groups)},
    }, separators=(",", ":"))


def planned_selection(group: str) -> list[str] | None:
    raw = os.environ.get("NORN_CI_SELECTION")
    if not raw or os.environ.get("NORN_CI_SCOPE") != "affected":
        return None
    data = json.loads(raw)
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip()
    if data["head"] != head or data["base"] != os.environ["NORN_CI_BASE"]:
        raise SystemExit("CI plan does not match this checkout")
    targets = data["targets"][group]
    crates = data["crates"]
    if (not isinstance(targets, list) or not targets
            or any(not re.fullmatch(r"[\w][\w.-]*:[\w][\w.-]*", t) for t in targets)
            or not re.fullmatch(r"[\w -]*", crates)
            or not set(ALWAYS.get(group, ())).issubset(targets)):
        raise SystemExit("invalid CI selection")
    return [crates, *targets]


def task_archives(cache: Path, *, subset: str | None = None) -> list[str]:
    """Only outputs and hashes are restored. Moon creates fresh states, even on a hit."""
    archives = set()
    for state in (cache / "states").glob("*/*/lastRun.json"):
        target = f"{state.parent.parent.name}:{state.parent.name}"
        if (subset and target not in ARCHIVE_SUBSETS[subset]) or state.is_symlink() or not state.is_file():
            continue
        try:
            result = json.loads(state.read_bytes())
        except (OSError, ValueError):
            result = None
        if not isinstance(result, dict):
            # Leave the full bundle intact if the state cannot be read.
            if subset:
                continue
            return []
        digest = result.get("hash")
        if result.get("exitCode") != 0 or result.get("target") != target:
            continue
        if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
            continue
        archive = cache / "outputs" / f"{digest}.tar.gz"
        if not archive.is_symlink() and archive.is_file():
            archives.add(archive.name)
    return sorted(archives)


def compiler_sessions(directory: Path) -> list[str]:
    """Only numeric fields from mbx 2.0 session reports enter the job summary."""
    rows = []
    incremental = []
    for path in sorted(directory.glob("*.json")):
        match = re.fullmatch(r"(lint|checker|cell|demo|native|shard-[12]|rivet-(?:clippy|doc|test)|datafusion-(?:check|test)|wasm-(?:target|checker|cell|cell-conformance))\.\d+\.json", path.name)
        if not match or path.is_symlink() or not path.is_file():
            continue
        try:
            stats = json.loads(path.read_bytes())
        except (OSError, ValueError):
            continue
        keys = ("session_duration_ns", "hits", "misses", "unconsulted", "prefetched_actions", "downloaded_bytes",
                "uploaded_bytes", "predictions_loaded", "remote_manifest_lookups", "remote_failures", "remote_skipped")
        if not isinstance(stats, dict) or stats.get("version") != 6 or not all(
                type(stats.get(k)) is int and 0 <= stats[k] < 2 ** 64 for k in keys):
            continue
        ns, hits, misses, unknown, fetched, size, sent, predictions, manifests, errors, skipped = (stats[k] for k in keys)
        rows.append(f"| {match[1]} | {ns / 1e9:.1f} | {hits} | {misses} | {unknown} | {fetched} | {size / 2**20:.1f} | "
                    f"{sent / 2**20:.1f} | {predictions} | {manifests} | {errors} | {skipped} |")
        # A compiler cache hit restores outputs only. Count misses actually
        # seeded from prior rustc state separately from hits and downloads.
        state = ("restored_compilations", "fetched_bytes", "fetch_duration_ns", "unpack_duration_ns",
                 "packed_units", "packed_bytes", "pack_duration_ns")
        values = [stats.get("shared_state_" + key) for key in state]
        if all(type(value) is int and 0 <= value < 2 ** 64 for value in values):
            restored, fetched_bytes, fetch_ns, unpack_ns, packed, packed_bytes, pack_ns = values
            incremental.append(f"| {match[1]} | {restored} | {fetched_bytes / 2**20:.1f} | {fetch_ns / 1e9:.2f} | "
                               f"{unpack_ns / 1e9:.2f} | {packed} | {packed_bytes / 2**20:.1f} | {pack_ns / 1e9:.2f} |")
    if not rows:
        return []
    if incremental:
        incremental = ["", "Incremental state (cumulative seconds, operations may overlap)", "",
                       "| Session | Seeded compilations | Fetch MiB | Fetch s | Unpack s | Packed units | Pack MiB | Pack s |",
                       "|---|" + "---:|" * 7, *incremental]
    return ["", "| Compiler session | Seconds | Hits | Misses | No lookup | Prefetched | Download MiB | "
            "Upload MiB | Predictions | Manifest lookups | Remote errors | Remote skipped |",
            "|---|" + "---:|" * 11, *rows, *incremental]


STALE_PROOF_SUITE = "norn-checker"
STALE_PROOF_TEST = "obligations::quint::driver::tests::recorded_guarantees_match_bound_results"
STALE_PROOF_ARTIFACTS = frozenset({
    "constitution.Melt.entity",
    "constitution.fine_mass.law",
    "constitution.melt.convert.action",
    "core.units",
    "core.Process.interface",
    "core.Conversion.interface",
})
STALE_PROOF_README = "crates/norn-checker/README.md"
STALE_PROOF_ANCHOR = "fresh-bounded-capture"
STALE_PROOF_RE = re.compile(
    r"\b(?:original|mutant) goal \d+: stale artifacts \{([^{}\r\n]{1,512})\}, "
    r"rerun the bounded backend and bind fresh evidence\b"
)
MAX_JUNIT_BYTES = 16 * 1024 * 1024


def _read_bounded_junit(path: Path) -> bytes | None:
    if path.is_symlink():
        return None
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(path, flags)
    except OSError:
        return None
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_JUNIT_BYTES:
            return None
        with os.fdopen(fd, "rb") as source:
            fd = -1
            raw = source.read(MAX_JUNIT_BYTES + 1)
    except OSError:
        return None
    finally:
        if fd >= 0:
            os.close(fd)
    return raw if len(raw) <= MAX_JUNIT_BYTES else None


def stale_proof_artifacts(junit_path: Path) -> list[str]:
    """Extract allowlisted stale constitution artifact IDs from a failed nextest replay."""
    raw = _read_bounded_junit(junit_path)
    if raw is None or b"\x00" in raw or re.search(rb"<!(?:DOCTYPE|ENTITY)\b", raw, re.IGNORECASE):
        return []
    try:
        root = ET.fromstring(raw.decode("utf-8", errors="replace"))
    except (ET.ParseError, ValueError):
        return []
    if root.tag != "testsuites":
        return []
    found: set[str] = set()
    for suite in root:
        if suite.tag != "testsuite" or suite.attrib.get("name") != STALE_PROOF_SUITE:
            continue
        for case in suite:
            if case.tag != "testcase" or case.attrib.get("name") != STALE_PROOF_TEST:
                continue
            outcomes = [child for child in case if child.tag in ("failure", "error")]
            if not outcomes:
                continue
            chunks = [msg for child in outcomes if (msg := child.attrib.get("message"))]
            chunks.extend(
                text for child in case
                if child.tag in ("failure", "error", "system-out", "system-err")
                and (text := "".join(child.itertext()))
            )
            for match in STALE_PROOF_RE.finditer("\n".join(chunks)):
                inner = match.group(1).strip()
                if re.fullmatch(r'"[^"\r\n]+"(?:,\s*"[^"\r\n]+")*', inner):
                    for token in re.findall(r'"([^"\r\n]+)"', inner):
                        if token in STALE_PROOF_ARTIFACTS:
                            found.add(token)
    return sorted(found)


def _ci_rest_1_junit(report_path: Path) -> Path:
    root = (
        report_path.parents[2]
        if len(report_path.parents) >= 3 and report_path.parent.name == "cache" and report_path.parent.parent.name == ".moon"
        else REPO
    )
    target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    base = Path(target) if target else root / "target"
    if not base.is_absolute():
        base = root / base
    return base / "nextest/ci-rest-1/junit.xml"


def _stale_proof_guide_link() -> str:
    server = os.environ.get("GITHUB_SERVER_URL", "").rstrip("/")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    sha = os.environ.get("GITHUB_SHA", "")
    if (re.fullmatch(r"https://[A-Za-z0-9.-]+(?::\d+)?", server)
            and re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo)
            and re.fullmatch(r"[0-9a-f]{40}", sha)):
        url = f"{server}/{repo}/blob/{sha}/{STALE_PROOF_README}#{STALE_PROOF_ANCHOR}"
    else:
        url = f"{STALE_PROOF_README}#{STALE_PROOF_ANCHOR}"
    return f"[`{STALE_PROOF_README}` (Fresh bounded capture)]({url})"


def task_times(path: Path, *, junit: Path | None = None) -> str:
    """Report each pass separately because Moon overwrites its report on every run."""
    data = json.loads(path.read_bytes())
    rows = []
    tests_1_failed = False
    for action in data["actions"]:
        node = action["node"]
        if node["action"] != "run-task":
            continue
        name, status = node["params"]["target"], action["status"]
        if name == "rust:tests-1" and status in ("failed", "failed-and-abort"):
            tests_1_failed = True
        if not action.get("duration"):
            continue
        if re.fullmatch(r"[\w.-]+:[\w.-]+", name) and re.fullmatch(r"[\w-]+", status):
            rows.append((action["duration"]["secs"], name, status))
    cached = sum(status.startswith("cached") for _, _, status in rows)
    lines = [f'Moon pass took {data["duration"]["secs"]}s. {cached}/{len(rows)} tasks cached.',
             "", "| Slowest tasks | Seconds | Result |", "|---|---:|---|"]
    lines.extend(f"| `{name}` | {secs} | {status} |" for secs, name, status in sorted(rows, reverse=True)[:5])
    if directory := os.environ.get("NORN_CI_MBX_REPORTS"):
        lines.extend(compiler_sessions(Path(directory)))
    if tests_1_failed:
        stale = stale_proof_artifacts(junit if junit is not None else _ci_rest_1_junit(path))
        if stale:
            items = ", ".join(f"`{artifact}`" for artifact in stale)
            lines.extend([
                "",
                f"Stale constitution proof artifacts (`{STALE_PROOF_TEST}`): {items}. "
                f"See {_stale_proof_guide_link()}.",
            ])
    return "\n".join(lines) + "\n"


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    groups = sub.add_parser("groups")
    groups.add_argument("--summary", type=Path)
    groups.add_argument("--output", type=Path)
    sub.add_parser("task-times")
    sub.add_parser("task-archives").add_argument("--subset", choices=ARCHIVE_SUBSETS)
    groups.add_argument("--split-checks", action="store_true")
    sub.add_parser("docs-only")
    sub.add_parser("targets").add_argument("group")
    selection = sub.add_parser("selection")
    selection.add_argument("group")
    selection.add_argument("--expand-checks", action="store_true",
                           help="Emit full checks members for isolated authoring using the same Moon graph")
    sub.add_parser("crates")
    cargo_args_parser = sub.add_parser("cargo-args")
    cargo_args_parser.add_argument("--shard", choices=("all", "shard-1", "shard-2"), default="all")
    sub.add_parser("report")
    args = parser.parse_args(argv)
    if args.command == "cargo-args":
        out = cargo_args(os.environ.get("NORN_CI_CRATES", ""), shard=args.shard)
        if out:
            print("\n".join(out))
        return 0
    if args.command == "docs-only":
        print("true" if docs_only() else "false")
        return 0
    if args.command == "task-archives":
        for archive in task_archives(REPO / ".moon/cache", subset=args.subset):
            print(archive if args.subset else f".moon/cache/outputs/{archive}")
        return 0
    if args.command == "task-times":
        print(task_times(REPO / ".moon/cache/runReport.json"))
        return 0
    if args.command == "selection":
        selected = planned_selection(args.group)
        if selected is not None:
            print("\n".join(selected))
            return 0
    plan = load()
    if args.command == "groups":
        if os.environ.get("NORN_CI_FEATURES_MODE") == "pr":
            plan.prune_empty_features()
        selected_groups = plan.groups(split_checks=args.split_checks)
        print(json.dumps(selected_groups))
        if args.output and not plan.full:
            with args.output.open("a", encoding="utf-8") as output:
                print("selection=" + worker_plan(plan, selected_groups), file=output)
        if args.summary:
            with args.summary.open("a", encoding="utf-8") as summary:
                print(report(plan, split_checks=args.split_checks), file=summary)
    elif args.command in {"targets", "selection"}:
        if args.command == "selection":
            crates = plan.crates()
            print("" if crates is None else " ".join(crates) or "none")
        expand_checks = args.command == "selection" and args.expand_checks
        print("\n".join(plan.targets(args.group, expand_checks=expand_checks)))
    elif args.command == "crates":
        crates = plan.crates()
        print("" if crates is None else " ".join(crates) or "none")
    else:
        print(report(plan))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
