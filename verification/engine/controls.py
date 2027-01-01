import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
import traceback
from typing import NamedTuple


ROOT = Path(__file__).resolve().parents[2]
POLICY = ROOT / "crates/norn-checker/src/proof_policy.json"
RESOLUTION = "crates/norn-kernel/src/quantity/resolution_core.rs"
CAS = "crates/norn-kernel/src/commit_versions.rs"
COUNTER = "crates/norn-kernel/src/counter_identity.rs"
HISTORY = "crates/norn-cell/src/history_selection.rs"
REPLAY = "crates/norn-kernel/src/action_commit/v2_replay_core.rs"
FORMAL_MANIFEST = ROOT / "verification/engine/formal-controls.json"


class ModelFault(NamedTuple):
    target: str
    before: str
    after: str


class Bridge(NamedTuple):
    path: str
    link: str
    files: tuple
    scope: str
    queries: dict
    assumptions: tuple
    open_steps: tuple


def _load_bridge(key, spec):
    queries = {}
    for symbol, item in spec["queries"].items():
        faults = {}
        for name, fault in item.get("faults", {}).items():
            target = fault.get("target")
            if target is not None and not (key == "checked_batch" and target == "transaction"):
                faults[name] = ModelFault(target, fault["before"], fault["after"])
            else:
                faults[name] = (fault["before"], fault["after"])
        queries[symbol] = (item["mode"], faults)
    return Bridge(
        spec["path"],
        spec["link"],
        tuple(spec["files"]),
        spec["scope"],
        queries,
        tuple(spec["assumptions"]),
        tuple(spec["open_steps"]),
    )


def _load_formal_manifest():
    raw = json.loads(FORMAL_MANIFEST.read_text(encoding="utf-8"))
    if raw.get("schema") != 1:
        raise ValueError(f"unsupported formal controls manifest schema: {raw.get('schema')}")
    controls_list = [
        (item["name"], item["law"], item["module"], item["function"], item["before"], item["after"])
        for item in raw["controls"]
    ]
    bridges = {key: _load_bridge(key, spec) for key, spec in raw["bridges"].items()}
    local = {key: _load_bridge(key, spec) for key, spec in raw["local_compositions"].items()}
    return controls_list, bridges, local


CONTROLS, BRIDGES, LOCAL_COMPOSITIONS = _load_formal_manifest()
COMPOSITIONS = BRIDGES | LOCAL_COMPOSITIONS


def sha(data):
    return hashlib.sha256(data).hexdigest()


def mutate_body(source, function, before, after):
    matches = list(re.finditer(rf"\bfn {re.escape(function)}(?:<[^>\n]+>)?\(", source))
    if len(matches) != 1 or before == after:
        raise ValueError(f"{function}: expected one executable function and a nontrivial change")
    start = matches[0].start()
    indent = re.match(r"[ \t]*", source[source.rfind("\n", 0, start) + 1:start]).group()
    end = source.index("\n" + indent + "}", start)
    body = source[start:end]
    if body.count(before) != 1:
        raise ValueError(f"{function}: mutation site changed")
    result = source[:start] + body.replace(before, after) + source[end:]
    return result, start


def mutate(source, function, before, after):
    result, start = mutate_body(source, function, before, after)
    contract = source.rindex("#[cfg_attr(verus_keep_ghost, verus_spec(", 0, start)
    lines = range(source.count("\n", 0, contract) + 1, source.count("\n", 0, start) + 2)
    return result, lines


MATCH_FAULTS = {
    "drop-default": (
        "compile", "compile_match", "(0..matrix.rows.len()).collect()",
        "(0..matrix.rows.len()).filter(|&i| matrix.rows.get(i) != Some(&matrix.full())).collect()",
        "interval_default", "wrong route for",
    ),
    "invert-bool": (
        "compile", "split", "targets.get_mut(idx)",
        "targets.get_mut(if dom_len == 2 { idx ^ 1 } else { idx })",
        "enum_routing", "wrong route for",
    ),
    "last-match": (
        "compile", "compile_match", "(0..matrix.rows.len()).collect()",
        "(0..matrix.rows.len()).rev().collect()",
        "priority", "wrong route for",
    ),
    "hide-gap": (
        "analyze", "missing", "if found.is_empty()", "if found.len() <= 1",
        "missing_variant", "missing variant omitted",
    ),
    "skip-shadow": (
        "analyze", "overlaps", ".skip(at.saturating_add(1))", ".skip(at.saturating_add(2))",
        "priority", "shadowed arm omitted",
    ),
}


MATCH_CRATE = "crates/norn-match"
MATCH_ROOT = ROOT / MATCH_CRATE


def match_material():
    source = MATCH_ROOT / "src"
    inputs = {path.name: sha(path.read_bytes()) for path in sorted(source.glob("*.rs"))}
    inputs["tests/soundness.rs"] = sha((MATCH_ROOT / "tests/soundness.rs").read_bytes())
    mutants, rejected = {}, {}
    for name, (module, fn, before, after, test, reason) in MATCH_FAULTS.items():
        path = source / (module + ".rs")
        changed, _ = mutate_body(path.read_text(), fn, before, after)
        mutants[name] = (path.name, changed, test, reason)
        rejected[name] = {"mutant_sha256": sha(changed.encode()), "test": test, "failure": reason}
    example, = re.findall(r'```compile_fail,E0451\n(.*?)\n```', (source / "compile.rs").read_text(), re.S)
    if example.count("let forged = CompiledMatch { root: u32::MAX, ..seed };") != 1:
        raise ValueError("missing private-constructor control")
    rejected["forge-root"] = {"mutant_sha256": sha(example.encode()), "failure": "E0451"}
    return {"inputs": inputs, "rejected_mutants": rejected}, mutants, example


def match_artifacts(output):
    libraries = {}
    directories = set()
    for line in output.splitlines():
        record = json.loads(line)
        if record["reason"] != "compiler-artifact":
            continue
        name = record["target"]["name"]
        for filename in record["filenames"]:
            path = Path(filename)
            if path.suffix not in {".rlib", ".rmeta", ".so"}:
                continue
            directories.add(path.parent)
            if (path.parent / "deps").is_dir():
                directories.add(path.parent / "deps")
            if name in {"norn_ir", "norn_match"} and path.suffix == ".rlib":
                if name in libraries and not libraries[name].samefile(path):
                    raise ValueError(f"ambiguous {name} artifacts: {libraries[name]}, {path}")
                libraries[name] = path.resolve(strict=True)
    if set(libraries) != {"norn_ir", "norn_match"}:
        raise ValueError(f"missing Cargo library artifacts: {libraries}")
    search = [arg for directory in sorted(directories) for arg in ("-L", f"dependency={directory}")]
    print(f"match artifacts: {libraries}, search: {search}", file=sys.stderr)
    return libraries, search


def check_match(work, files):
    evidence, mutants, example = match_material()
    checkout(work, files, {
        f"{MATCH_CRATE}/{path if '/' in path else 'src/' + path}": digest
        for path, digest in evidence["inputs"].items()
    })
    build_env, run_env, _ = _prepare_cargo_envs(enable_mbx=True)
    source = work / MATCH_CRATE / "src"
    target = work / "target"
    cargo = ["cargo", "build", "--lib", "--locked", "--target-dir", str(target),
             "--message-format=json-render-diagnostics", "-p", "norn-ir", "-p", "norn-match"]
    build = subprocess.run(cargo, cwd=work, env=build_env, text=True, capture_output=True, timeout=600)
    _log_mbx_summary(build.stderr)
    if build.returncode:
        raise ValueError(f"match clean build failed\n{build.stdout}{build.stderr}")
    libraries, search = match_artifacts(build.stdout)
    common = ["rustc", "--edition=2024", *search, "--extern", f"norn_ir={libraries['norn_ir']}"]
    test = work / MATCH_CRATE / "tests/soundness.rs"

    def exercise(folder, library, *args):
        library = library.resolve(strict=True)
        binary = folder / "witnesses"
        subprocess.run([*common, "--test", str(test), "--extern", f"norn_match={library}",
                        "-o", str(binary)], cwd=folder, env=run_env, check=True, stdout=sys.stderr, timeout=120)
        return subprocess.run([str(binary), *args], cwd=folder, env=run_env, text=True, timeout=60,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    clean = libraries["norn_match"]
    baseline = exercise(work, clean)
    if baseline.returncode or "4 passed; 0 failed" not in baseline.stdout:
        raise ValueError(f"expected all four baseline tests\n{baseline.stdout}")
    print(baseline.stdout, file=sys.stderr)
    doc = subprocess.run(["cargo", "test", "--locked", "--target-dir", str(target), "-p", "norn-match",
                          "--doc", "CompiledMatch"], cwd=work, env=run_env, text=True, timeout=600,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if doc.returncode or "1 passed; 0 failed" not in doc.stdout:
        raise ValueError(f"expected CompiledMatch compile-fail doctest\n{doc.stdout}")
    probe = subprocess.run([*common, "--crate-type=lib", "--extern", f"norn_match={clean}", "-"],
                           cwd=work, env=run_env, input=example, text=True, capture_output=True, timeout=60)
    if probe.returncode != 1 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != ["E0451"]:
        raise ValueError(f"expected private field rejection\n{probe.stderr}")
    print("rejected forge-root with E0451", file=sys.stderr)
    for name, (filename, changed, case, reason) in mutants.items():
        folder = shutil.copytree(source, work / "mutants" / name)
        (folder / filename).write_text(changed)
        library = folder / "libnorn_match.rlib"
        subprocess.run([*common, "--crate-name=norn_match", "--crate-type=rlib", "lib.rs",
                        "-o", str(library)], cwd=folder, env=run_env, check=True, stdout=sys.stderr, timeout=120)
        result = exercise(folder, library, "--exact", case)
        if (result.returncode != 101 or reason not in result.stdout
                or "0 passed; 1 failed" not in result.stdout):
            raise ValueError(f"{name}: expected {case} assertion failure\n{result.stdout}")
        print(f"rejected {name} by {case}", file=sys.stderr)
    return evidence


NATIVE_API = ("-p", "norn-api", "--features", "native")
SUITES = {
    "observation_cache": (("-p", "norn-cell", "--lib"), "observation_quality::", "crates/norn-cell/src/observation_quality.rs"),
    "cached_laws": (("-p", "norn-kernel", "--lib"), "action_commit::v2_exec::rules::", "crates/norn-kernel/src/action_commit/v2_rules.rs"),
    "action_mount": ((*NATIVE_API, "--lib"), "actions::v2::", "crates/norn-api/src/actions/v2.rs"),
    "tenant_open": ((*NATIVE_API, "--lib"), "runtime::changes::", "crates/norn-api/src/runtime/changes.rs"),
    "warm_store": ((*NATIVE_API, "--test", "suites"), "woken_stores::", "crates/norn-api/tests/woken_stores.rs"),
    "residency": ((*NATIVE_API, "--lib"), "pack_registry::tests::", "crates/norn-api/src/pack_registry/tests.rs"),
    "entities": (("-p", "norn-authz", "--lib"), "tests::pdp::", "crates/norn-authz/src/tests.rs"),
    "direct": (("-p", "norn-core", "--lib"), "check::tests::", "crates/norn-core/src/check.rs"),
    "grants": (("-p", "norn-authz", "--lib"), "grants::differential_tests::", "crates/norn-authz/src/grants.rs"),
    "labels": (("-p", "norn-checker", "--lib"), "ifc::v2::lattice::tests::", "crates/norn-checker/src/ifc/v2/lattice.rs"),
    "observations": (("-p", "norn-tests-core", "--test", "suites"), "norn_core::soundness::observations::",
                     "crates/norn-core/tests/observations.rs"),
    "packed": (("-p", "norn-tests-core", "--test", "suites"), "norn_mc::", "crates/norn-mc/tests/suites.rs"),
    "search": (("-p", "norn-cell", "--lib"), "search::tests::", "crates/norn-cell/src/search/tests.rs"),
    "repeats": (("-p", "norn-kernel", "--test", "suites"), "repeat_answers::", "crates/norn-kernel/tests/repeat_answers.rs"),
    "call_plan": (("-p", "norn-kernel", "--lib"), "action_commit::v2_commit::tests::", "crates/norn-kernel/src/action_commit/v2_commit.rs"),
}
EVOLUTION_ENGINE_SUITES = {
    "cell_engine_release": (("-p", "norn-cell", "-p", "norn-kernel", "--lib"), "engine_release::tests::", "crates/norn-cell/src/engine_release.rs"),
    "evolution_bounds": (("-p", "norn-cell", "-p", "norn-kernel", "--lib"), "limits::tests::", "crates/norn-kernel/src/limits.rs"),
}
EVOLUTION_CLI_SUITES = {
    "pack_lock": (("-p", "norn-pack-lock", "--lib"), "tests::", "crates/norn-pack-lock/src/tests.rs"),
}
SCORING = "crates/norn-cell/src/search/scoring.rs"
SEGMENTS = "crates/norn-cell/src/search/store.rs"
CELL_ENGINE_RELEASE = "crates/norn-cell/src/engine_release.rs"
KERNEL_LIMITS = "crates/norn-kernel/src/limits.rs"
RESOLVE = "crates/norn-kernel/src/action_commit/resolve.rs"
BIND = "crates/norn-kernel/src/action_commit/v2_bind.rs"
EXECUTOR = "crates/norn-kernel/src/action_commit/v2_exec.rs"
CONFIDENTIAL = "crates/norn-kernel/src/action_commit/v2_confidential.rs"
AUTHORITY = "crates/norn-kernel/src/action_commit/v2_authority.rs"
PLAN = "crates/norn-kernel/src/action_commit/v2_commit.rs"
PUBLICATION = "crates/norn-kernel/src/action_commit/v2_publication.rs"


def _repeat_mutant(row, *edits):
    return "repeats", "repeated_calls_keep_their_answers", f"changed: {row} -> ", edits


UNREAD = ".map_err(super::super::host_failure)?;\n"
EMPTY = ".unwrap_or(FactState { version: FactVersion::ABSENT, values: None });\n"
PACK_LOCK_STORE = "crates/norn-pack-lock/src/store.rs"
PACK_LOCK_MOD = "crates/norn-pack-lock/src/lib.rs"
ENGINE_RUNTIME = {
    "pool-observe-local-cache": (
        "observation_cache", "observation_entries_belong_to_one_handle", "shared local observations",
        (("crates/norn-cell/src/model.rs", "OnceLock<Box<crate::observation_quality::ObservationCache>>", "OnceLock<Arc<crate::observation_quality::ObservationCache>>"),
         ("crates/norn-cell/src/model.rs", "self.observations.get_or_init(Box::default)", "self.observations.get_or_init(Arc::default)"),
         ("crates/norn-cell/src/model.rs", "inner: Arc::clone(&self.inner),\n            observations: std::sync::OnceLock::new()", "inner: Arc::clone(&self.inner), observations: self.observations.clone()"))),
    "pool-keep-stale-law": (
        "cached_laws", "law_preparation_is_lazy_and_bound_to_each_policy_revision", "stale law",
        (("crates/norn-kernel/src/action_commit/v2_rules.rs", "self.prepared = Arc::default();", ""),)),
    "pool-accept-stale-selection": (
        "warm_store", "warm_opens_recheck_receipt_scope_seal_and_selected_version", "accepted stale selection",
        (("crates/norn-cell/src/store.rs", "selected.is_some() && selected != active.as_ref()", "selected.is_some() && active.is_none()"),)),
    "pool-accept-oversized-locale": (
        "residency", "retained_components_prevent_retirement_and_eviction", "oversized locale",
        (("crates/norn-api/src/pack_registry.rs", "label_reserve(self.world.canonical.as_ref().len()).checked_sub(charge)", "usize::MAX.checked_sub(charge)"),)),
    "pool-keep-duplicate-on-open": (
        "tenant_open", "concurrent_tenants_share_unscoped_compilation", "store kept own model",
        (("crates/norn-api/src/runtime.rs", "store.reuse_compilation(pack.model());", "store.reuse_compilation(&store.model().clone());"),)),
    "pool-keep-duplicate-on-install": (
        "tenant_open", "shared_definitions_do_not_share_an_install_or_an_authorization", "store kept own model",
        (("crates/norn-api/src/runtime.rs", "cell.reuse_compilation(pack.model());", "let own = cell.owner().model().clone(); cell.reuse_compilation(&own);"),)),
    "pool-split-world": (
        "residency", "separate_receipts_racing_to_publish_share_only_the_world", "split world",
        (("crates/norn-api/src/pack_registry.rs", "&& !Arc::ptr_eq(&shared.world, &pack.world)", "&& Arc::ptr_eq(&shared.world, &pack.world)"),)),
    "pool-refresh-bypassed-projection": (
        "residency", "exact_sources_select_the_overlay_even_when_the_selector_collides", "bypass reordered residents",
        (("crates/norn-api/src/pack_registry.rs", "let retired = pool.insert(&pack);", "if let Some(source) = pool.peek(|p| Arc::ptr_eq(&p.world, &pack.world)) { pool.touch(&source); } let retired = pool.insert(&pack);"),)),
    "pool-discard-pinned-label": (
        "residency", "retained_components_prevent_retirement_and_eviction", "lost pinned locale",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(cached).map(|_| key.clone())", "Some(key.clone()).or_else(|| Arc::get_mut(cached).map(|_| key.clone()))"),)),
    "pool-evict-live-catalog": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live catalog",
        (("crates/norn-cell/src/model.rs", "Arc::get_mut(&mut inner.definition_work).is_none()", "Arc::get_mut(&mut inner.definition_work).is_some_and(|_| false)"),)),
    "pool-evict-live-source": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live source",
        (("crates/norn-cell/src/model.rs", "Arc::strong_count(&source.0) > local", "Arc::strong_count(&source.0) > local.saturating_add(1)"),)),
    "pool-reuse-other-mount": (
        "action_mount", "action_mount_uses_version_and_receipt_for_cached_outcomes", "mount reused other receipt",
        (("crates/norn-api/src/actions/v2.rs", "&known.identity == identity", "known.identity.0 == identity.0"),)),
    "pool-accept-old-binding": (
        "residency", "an_installation_binds_both_source_and_revision", "obsolete binding",
        (("crates/norn-api/src/pack_registry.rs", "self.version == version && self.pack.receipt_sha256() == receipt", "self.version <= version && self.pack.receipt_sha256() == receipt"),)),
    "pool-evict-live-policy": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live policy",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(&mut pack.policy_snapshot).is_none()", "Arc::get_mut(&mut pack.policy_snapshot).is_some_and(|_| false)"),)),
    "pool-evict-live-markings": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live markings",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(&mut pack.markings).is_none()", "Arc::get_mut(&mut pack.markings).is_some_and(|_| false)"),)),
    "pool-evict-live-views": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live views",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(&mut pack.views).is_none()", "Arc::get_mut(&mut pack.views).is_some_and(|_| false)"),)),
    "pool-evict-live-labels": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live labels",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(label).is_none()", "Arc::get_mut(label).is_some_and(|_| false)"),)),
    "pool-evict-live-actions": (
        "residency", "retained_components_prevent_retirement_and_eviction", "retired live actions",
        (("crates/norn-api/src/pack_registry.rs", "Arc::get_mut(v2).is_none()", "Arc::get_mut(v2).is_some_and(|_| false)"),)),
    "pool-ignore-cell-scope": (
        "warm_store", "warm_opens_recheck_receipt_scope_seal_and_selected_version", "wrong scope accepted",
        (("crates/norn-cell/src/definition_scope.rs", ".is_none_or(|bound| bound == scope)", ".is_none_or(|bound| bound == scope || bound != scope)"),)),
    "pool-reuse-other-scope": (
        "entities", "reusing_entities_still_checks_the_current_request_and_grant", "reused scope",
        (("crates/norn-authz/src/pdp.rs", "&& &entry.scope == scope", ""),)),
    "pool-reuse-other-entitlements": (
        "entities", "reusing_entities_still_checks_the_current_request_and_grant", "reused kinds",
        (("crates/norn-authz/src/pdp.rs", "&& entry.kinds.as_ref() == kinds", ""),)),
    "pool-forget-model-pin": (
        "residency", "ownership_survives_pressure_and_releasing_a_handle_does_not_refresh_it", "partial eviction",
        (("crates/norn-api/src/pack_registry.rs", "usize::from(world.model.has_external_handles(&world.canonical))", "0"),)),
    "pool-evict-pinned-prefix": (
        "residency", "ownership_survives_pressure_and_releasing_a_handle_does_not_refresh_it", "interleaved pins",
        (("crates/norn-api/src/pack_registry.rs", "if row.owners == 0 {", "if row.owners <= 1 {"),)),
    "pool-ignore-canonical-set": (
        "residency", "exact_sources_select_the_overlay_even_when_the_selector_collides", "wrong overlay",
        (("crates/norn-api/src/pack_registry.rs", "&& self.canonical.as_ref() == active.canonical_set", ""),)),
    "pool-ignore-registry": (
        "residency", "exact_sources_select_the_overlay_even_when_the_selector_collides", "wrong overlay",
        (("crates/norn-api/src/pack_registry.rs", "&& self.registry.as_ref() == active.registry.as_slice()", ""),)),
    "pool-ignore-pinned-weight": (
        "residency", "the_shortest_eligible_prefix_matches_all_victim_subsets", "assertion `left == right` failed",
        (("crates/norn-api/src/pack_registry/eviction.rs", "if row.owners != 0 {", "if row.owners > 1 {"),)),
    "pool-reject-exact-cap": (
        "residency", "the_shortest_eligible_prefix_matches_all_victim_subsets", "assertion `left == right` failed",
        (("crates/norn-api/src/pack_registry/eviction.rs", "if incoming > budget {", "if incoming >= budget {"),)),
    "pool-reuse-other-schema": (
        "entities", "reusing_entities_still_checks_the_current_request_and_grant", "reused schema",
        (("crates/norn-authz/src/pdp.rs", "self.access.shares_schema(&entry.access)", "self.access.shares_schema(&self.access)"),)),
    "pool-reuse-other-principal": (
        "entities", "reusing_entities_still_checks_the_current_request_and_grant", "intruder",
        (("crates/norn-authz/src/pdp.rs", "&& entry.principal == request.principal", ""),)),
    "pool-reuse-other-resource": (
        "entities", "reusing_entities_still_checks_the_current_request_and_grant", "no total",
        (("crates/norn-authz/src/pdp.rs", "&& entry.resource == request.resource", ""),)),
    "loop-confuse-left-binding": (
        "direct", "direct_predicates_keep_unused_input_observations", "assertion `left == right` failed",
        (("crates/norn-core/src/predicate_core.rs", "binding.name == lhs",
          "binding.name == rhs"),)),
    "loop-forget-predicate-read": (
        "direct", "direct_predicates_keep_unused_input_observations", "direct comparison expected",
        (("crates/norn-core/src/predicate_core.rs", "reads | (1_u64 << bit)",
          "reads"),)),
    "loop-omit-result-weight": (
        "direct", "direct_predicates_keep_unused_input_observations", "plan.evaluate(&data, 9).is_none()",
        (("crates/norn-core/src/predicate_core.rs", "let mut fuel = 4_u64;",
          "let mut fuel = 2_u64;"),)),
    "loop-drop-input-charge": (
        "direct", "direct_predicates_keep_unused_input_observations", "plan.evaluate(&data, 9).is_none()",
        (("crates/norn-core/src/predicate_core.rs", "fuel.saturating_add(2)",
          "fuel.saturating_add(1)"),)),
    "skip-predicate-dispatch": (
        "direct", "direct_predicates_keep_unused_input_observations", "direct observation missing",
        (("crates/norn-core/src/eval.rs", "predicate.evaluate(inputs, budget)",
          "predicate.evaluate(inputs, budget).filter(|_| false)"),)),
    "accept-optional-input": (
        "direct", "direct_predicates_keep_unused_input_observations", "unsupported direct predicate",
        (("crates/norn-core/src/predicate.rs", "let CoreType::Int(range) = &binding.ty else {\n                return None;\n            };",
          "let ty = if let CoreType::Option { inner } = &binding.ty { inner.as_ref() } else { &binding.ty };\n            let CoreType::Int(range) = ty else { return None; };"),)),
    "skip-intermediate-operation": (
        "direct", "direct_predicates_keep_unused_input_observations", "unsupported direct predicate",
        (("crates/norn-core/src/predicate.rs", "            } else {\n                return None;\n            };\n            sources.push",
          "            } else {\n                Operand::Literal(0)\n            };\n            sources.push"),)),
    "accept-narrow-parameter": (
        "direct", "direct_predicates_keep_unused_input_observations", "unsupported direct predicate",
        (("crates/norn-core/src/predicate.rs", "if program.params.get(*param)?.ty != binding.ty {",
          "if false {"),)),
    "accept-narrow-literal": (
        "direct", "direct_predicates_keep_unused_input_observations", "unsupported direct predicate",
        (("crates/norn-core/src/predicate.rs", "if !(range.lo..=range.hi).contains(value) {",
          "if false {"),)),
    "reuse-first-grant": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", ".get(pos)",
          ".get(0)"),)),
    "drop-marking-level": (
        "labels", "normalization_keeps_exactly_the_uncovered_paths", "assertion `left == right` failed",
        (("crates/norn-checker/src/ifc/v2/lattice.rs", "level: label.level,\n                overflow: BTreeSet::new(),",
          "level: 0,\n                overflow: BTreeSet::new(),"),)),
    "reverse-comparison-operands": (
        "direct", "direct_predicates_keep_unused_input_observations", "assertion `left == right` failed",
        (("crates/norn-core/src/predicate.rs", "&sources, lhs.raw(), rhs.raw(), relation",
          "&sources, rhs.raw(), lhs.raw(), relation"),)),
    "inflate-comparison-budget": (
        "direct", "direct_predicates_keep_unused_input_observations", "plan.evaluate(&data, 9).is_none()",
        (("crates/norn-core/src/predicate.rs", "            budget,",
          "            u64::MAX,"),)),

    "allow-repeated-ordered-path": (
        "observations", "ordered_input_slots_reject_wrong_missing_and_repeated_values", "assertion `left == right` failed",
        (("crates/norn-core/src/eval/inputs.rs", "prev.borrow() >= path",
          "prev.borrow() > path"),)),
    "decline-direct-predicate": (
        "direct", "direct_predicates_keep_unused_input_observations", "direct comparison expected",
        (("crates/norn-core/src/predicate.rs", "let full = complete?;",
          "let full = complete.filter(|_| false)?;"),)),
    "ignore-comparison-result-id": (
        "direct", "direct_predicates_keep_unused_input_observations", "other.compiled().predicate.is_none()",
        (("crates/norn-core/src/predicate.rs", "|| last.id != program.body.result",
          ""),)),
    "choose-wrong-comparison": (
        "direct", "direct_predicates_keep_unused_input_observations", "assertion `left == right` failed",
        (("crates/norn-core/src/predicate.rs", "BinOp::Gt => Relation::Greater",
          "BinOp::Gt => Relation::Less"),)),
    "load-same-operand-twice": (
        "direct", "direct_predicates_keep_unused_input_observations", "assertion `left == right` failed",
        (("crates/norn-core/src/predicate.rs", "self.code.right.load(inputs)?",
          "self.code.left.load(inputs)?"),)),
    "grant-unknown-name": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "let Some(&id) = self.names.get(query.capability) else {\n            return false;\n        };",
          "let id = self.names.get(query.capability).copied().unwrap_or(0);"),)),
    "merge-permission-sets": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "                    ids.clear();",
          ""),)),
    "drop-session-from-grant": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "&& self.agent_session_id.as_deref() == query.agent_session_id",
          ""),)),
    "drop-scope-from-grant": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "&& self.scope == *scope",
          ""),)),
    "drop-binding-from-grant": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "&& self.binding.as_ref() == query.binding",
          ""),)),
    "drop-subject-from-grant": (
        "grants", "permission_names_stay_with_their_exact_grant", "assertion `left == right` failed",
        (("crates/norn-authz/src/grants.rs", "&& self.subject_id == query.subject_id",
          ""),)),
    "ignore-marking-overflow": (
        "labels", "normalization_keeps_exactly_the_uncovered_paths", "assertion `left == right` failed",
        (("crates/norn-checker/src/ifc/v2/lattice.rs", "if label.overflow.is_empty() {",
          "if true {"),)),
    "ignore-marking-parents": (
        "labels", "normalization_keeps_exactly_the_uncovered_paths", "assertion `left == right` failed",
        (("crates/norn-checker/src/ifc/v2/lattice.rs", "super::normalize_core::normalize_bits(label.bits, &self.closure)",
          "label.bits"),)),
    "drop-marking-locality": (
        "labels", "normalization_keeps_exactly_the_uncovered_paths", "assertion `left == right` failed",
        (("crates/norn-checker/src/ifc/v2/lattice.rs", "                local_only: label.local_only,\n                integrity: label.integrity,",
          "                local_only: false,\n                integrity: label.integrity,"),)),
    "ignore-caller-limit": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/eval.rs", "core.budget().min(limit),\n        tzdb,",
          "core.budget(),\n        tzdb,"),)),
    "reverse-scalar-branch": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/vm.rs", "if !cond {\n                    pc = usize::from(instr.b);",
          "if cond {\n                    pc = usize::from(instr.b);"),)),
    "reverse-batch-branch": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/batch.rs", "let then_mask = active & cond_bits;",
          "let then_mask = active & !cond_bits;"),)),
    "exchange-lane-components": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/batch.rs", "ExecutedMask::from_words(r_mask, e_mask)",
          "ExecutedMask::from_words(e_mask, r_mask)"),)),
    "decline-complete-observations": (
        "observations", "complete_observations_require_both_components", "complete observations must share storage",
        (("crates/norn-core/src/eval.rs", "if let Some(full) = &compiled.complete",
          "if let Some(full) = compiled.complete.as_ref().filter(|_| false)"),)),
    "disable-batch-spill-gate": (
        "observations", "divergent_paths_exceed_one_observation_word", "assertion `left == right` failed",
        (("crates/norn-core/src/vm.rs", "&& compiled.read_paths.len() <= 64",
          "&& compiled.read_paths.len() <= 128"),)),
    "swap-path-index": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/compiled.rs", ".binary_search(path)",
          ".binary_search(path).map(|i| if i == 0 { 2 } else if i == 2 { 0 } else { i })"),)),
    "swap-value-binding": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/eval/inputs.rs", ".get_mut(index)",
          ".get_mut(if index == 0 { 2 } else if index == 2 { 0 } else { index })"),)),
    "observe-presence-as-read": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/vm.rs", "executed.mark_exists(read_id);",
          "executed.mark_read(read_id);"),)),
    "reuse-first-lane-observations": (
        "observations", "branch_observations_follow_the_selected_source_path", "assertion `left == right` failed",
        (("crates/norn-core/src/batch.rs", "let r_mask = read_masks.get(lane)",
          "let r_mask = read_masks.first()"),)),
    "ignore-presence-on-share": (
        "observations", "complete_observations_require_both_components", "assertion `left == right` failed",
        (("crates/norn-core/src/eval.rs", "                full.exists,",
          "                self.exists_lo,"),)),
    "omit-presence-from-catalog": (
        "observations", "complete_observations_require_both_components", "assertion `left == right` failed",
        (("crates/norn-core/src/eval.rs", "if all.exists.contains(path) {",
          "if false {"),)),
    "ignore-batch-budget": (
        "observations", "complete_observations_require_both_components", "assertion `left == right` failed",
        (("crates/norn-core/src/batch.rs", "&& core.budget() >= core.report().cost_bound",
          "&& core.report().cost_bound > 0"),)),
    "resume-overflowed-lane": (
        "observations", "overflow_in_a_branch_stops_before_the_merge", "assertion `left == right` failed",
        (("crates/norn-core/src/batch.rs", "state.if_stack.pop();\n                active = saved_active & !trapped;",
          "state.if_stack.pop();\n                active = saved_active;"),)),
    "omit-spilled-observations": (
        "observations", "missing_values_and_presence_probes_have_separate_masks", "assertion `left == right` failed",
        (("crates/norn-core/src/eval.rs", "for (word_idx, &word) in hi.iter().enumerate() {",
          "for (word_idx, &word) in hi.iter().enumerate().skip(1) {"),)),
    "write-fields-in-sequence": (
        "packed", "packed_swap_reads_the_old_state", "a write read an earlier write of the same step",
        (("crates/norn-mc/src/packed.rs", "        write_codes.push(computed);",
          "        if let (Some(field_span), Some(val)) = (write.field_span, computed) {\n"
          "            write_bits_in_place(next, field_span, val);\n"
          "        }\n"
          "        write_codes.push(computed);"),)),
    "unencodable-successor": (
        "packed", "packed_swap_reads_the_old_state", 'Invalid("one is outside its state layout")',
        (("crates/norn-mc/src/state.rs", "Some(instance) if write.domain.admits(&value) => {",
          "Some(instance) if write.domain.admits(&value) => { instance.clock = u32::MAX;"),)),
    "drop-frontier-at-budget": (
        "packed", "packed_budget_keeps_the_frontier", "a frontier state was dropped",
        (("crates/norn-mc/src/explore.rs", "return Ok(Some(Explored::Budget));", "continue;"),)),
    "count-undisclosed-documents": (
        "search", "search_totals_count_only_disclosed_documents", "the total counted an undisclosed document",
        ((SCORING, "let total_hits = u64::try_from(candidates.len()).unwrap_or(u64::MAX);",
          "let total_hits = term_summaries.iter().flatten().map(|(_, block)| block.doc_ids.len()).sum::<usize>();\n"
          "        let total_hits = u64::try_from(total_hits).unwrap_or(u64::MAX);"),)),
    "match-withheld-field": (
        "search", "search_never_matches_a_withheld_field", "a withheld field decided a match",
        ((SCORING, "if !visibility.permits_field(object_type, object_id, field) {",
          "if !visibility.permits_field(object_type, object_id, field) && value.is_empty() {"),)),
    "return-deleted-document": (
        "search", "cold_restart_with_wiped_cache_preserves_governed_hits_and_tombstones",
        "tombstoned d2 excluded, d1 deduplicated",
        ((SCORING, "tombstones.get(&key).copied()", "tombstones.get(&key).copied().filter(|_| false)"),)),
    "share-cache-across-scopes": (
        "search", "search_scopes_do_not_share_cached_blocks", "reused a block from another scope",
        ((SEGMENTS, 'let key = format!("{object_path}@{start}..{end}:{expected_sha256}");',
          'let key = format!("{}@{start}..{end}:{expected_sha256}", object_path.rsplit(\'/\').next().unwrap_or(object_path));'),)),
    "accept-unverified-cache-bytes": (
        "search", "corrupt_disk_cache_is_rejected_without_promoting_to_memory",
        "tampered disk file must fail verification",
        ((SEGMENTS, "        if actual != expected_sha256 {\n            if let Err(_err)",
          "        if actual != expected_sha256 && bytes.is_empty() {\n            if let Err(_err)"),)),
    "repeat-answers-with-the-new-record": _repeat_mutant(
        "price Same",
        (RESOLVE, "V2ReplayDecision::Replayed(record) => V2ReplayDecision::Replayed(record.clone()),",
         "V2ReplayDecision::Replayed(record) => V2ReplayDecision::Replayed(match *asked {\n"
         "            Asked::Named { record, .. } => record.clone(),\n"
         "            Asked::Generated { .. } => record.clone(),\n"
         "        }),")),
    "repeat-compares-one-input-with-itself": _repeat_mutant(
        "price OtherInput",
        (RESOLVE, "(exact_text(&record.input), exact_text(asked.input()))",
         "(exact_text(asked.input()), exact_text(asked.input()))")),
    "repeat-compares-the-computed-input": _repeat_mutant(
        "note_on Same",
        (RESOLVE, "(exact_text(&record.input), exact_text(asked.input()))",
         "(exact_text(record.effective_input.as_ref().unwrap_or(&record.input)), exact_text(asked.input()))")),
    "repeat-compares-one-identity-with-itself": _repeat_mutant(
        "price OtherActor",
        (RESOLVE, "identity: call_identity(record),\n                    effect_kind",
         "identity: call_identity(match *asked {\n"
         "                        Asked::Named { record, .. } => record,\n"
         "                        Asked::Generated { .. } => record,\n"
         "                    }),\n                    effect_kind")),
    "repeat-reads-a-damaged-record-as-none": _repeat_mutant(
        "note Damaged",
        (RESOLVE, "Recorded::Unreadable => StoredCall::Unreadable,", "Recorded::Unreadable => StoredCall::Empty,")),
    "named-repeat-reads-a-failure-as-none": _repeat_mutant(
        "price Same Read(1)", (RESOLVE, UNREAD + "    let earlier", EMPTY + "    let earlier")),
    "generated-repeat-reads-a-failure-as-none": _repeat_mutant(
        "note Same Read(1)", (RESOLVE, UNREAD + "    let fixed_trigger", EMPTY + "    let fixed_trigger")),
    "lost-race-reads-a-failure-as-none": _repeat_mutant(
        "price Empty RaceThenRead", (RESOLVE, UNREAD + "    let record", EMPTY + "    let record")),
    "named-repeat-skips-the-created-rows": _repeat_mutant(
        "pack Same GivenForbidden", (RESOLVE, "named.request.gate.admit_created(named.bound)?;", "")),
    "generated-repeat-skips-the-created-rows": _repeat_mutant(
        "note_on Same GivenForbidden",
        (RESOLVE, "gate.admit_created(&bound)?;", "let _ = (gate, &bound);")),
    "named-repeat-skips-the-access-decision": _repeat_mutant(
        "price Same ReadThenForbidden",
        (RESOLVE, "caller\n"
         "                    .authorize_request(&named.request, named.record)\n"
         "                    .map_err(denied)?;", "")),
    "generated-repeat-skips-the-access-decision": _repeat_mutant(
        "note Same ReadThenForbidden",
        (RESOLVE, "gate.admit_created(&bound)?;\n                caller.authorize_recorded(host, &record)?;",
         "gate.admit_created(&bound)?;")),
    "generated-race-skips-the-access-decision": _repeat_mutant(
        "note Empty RaceThenForbidden",
        (RESOLVE, "Path::GeneratedRace => {\n                caller.authorize_recorded(host, &record)?;",
         "Path::GeneratedRace => {")),
    "authority-race-answers-without-a-new-attempt": _repeat_mutant(
        "settle Empty RaceThenForbidden",
        (EXECUTOR, "LostRace::Repeat(_) if decl.authority.is_some() => Ok(None),\n", "")),
    "repeat-skips-the-current-guards": _repeat_mutant(
        "settle Same TargetChanged",
        (RESOLVE, "authority::still_holds(\n"
         "                    host,\n"
         "                    (caller.decl, holding.guards),\n"
         "                    (named.bound, holding.inputs, holding.today),\n"
         "                    (holding.policy, holding.labels, holding.clearance),\n"
         "                )?;", "let _ = holding;")),
    "ended-access-ignores-the-actor": _repeat_mutant(
        "settle OtherActor TargetForbidden",
        (RESOLVE, "record.actor == call.actor && record.input == call.input", "record.input == call.input")),
    "ended-access-ignores-the-input": _repeat_mutant(
        "settle OtherInput TargetForbidden",
        (RESOLVE, "record.actor == call.actor && record.input == call.input", "record.actor == call.actor")),
    "repeat-leaves-a-closed-outcome-closed": _repeat_mutant(
        "pay_too_much cleared Same",
        (RESOLVE, "        caller.project(host, *record, known_version)",
         "        let _ = known_version;\n        Ok(ActionOutcome::Replayed { record: *record })")),
    "lost-race-leaves-a-closed-outcome-closed": _repeat_mutant(
        "pay_too_much cleared Empty Race { rival: Same, at: 1 }",
        (RESOLVE, "Path::RefusalRace if caller.opening.asked == OutcomeClearance::Uncleared => {",
         "Path::RefusalRace => {")),
    "retry-after-any-conflict": _repeat_mutant(
        "note_on Empty Race { rival: TargetChange, at: 1 }",
        (RESOLVE, "if attempted.series_conflict_keys.contains(key) =>",
         "if attempted.series_conflict_keys.contains(key) || !key.key.is_empty() =>")),
    "number-before-the-repeat": _repeat_mutant(
        "note Same NumbersUsedUp",
        (BIND, "    let (vacant, mut slots) = match resolve_generated(",
         "    allocate_series_slots(\n"
         "        host,\n        catalog,\n        (caller.call, decl, &series_indices, inputs),\n"
         "        &mut std::iter::repeat_with(|| None).take(slots.len()).collect::<Vec<_>>(),\n"
         "        (clearance, log, today),\n    )?;\n"
         "    let (vacant, mut slots) = match resolve_generated(")),
    "generated-repeat-asks-about-another-record": _repeat_mutant(
        "note Same RecordedForbidden",
        (RESOLVE, "self.authorize(&record.object, state.values.as_ref())",
         "self.authorize(&FactKey::new(record.object.object_type.as_str(), \"\"), state.values.as_ref())")),
    "named-repeat-uses-the-stored-mandate": _repeat_mutant(
        "finish Same MandateRenewed",
        (RESOLVE, ".authorize_request(&named.request, named.record)", ".authorize_request(&named.request, &record)")),
    "repeat-forgets-the-earlier-claims": _repeat_mutant(
        "trim EarlierClaims", (RESOLVE, "earlier: earlier.as_ref(),", "earlier: earlier.as_ref().filter(|_| false),")),
    "earlier-claims-ignore-the-mode": _repeat_mutant(
        "trim ForgedMode",
        (BIND, "            (row.mode, claim)\n        })\n        .collect();\n    let as_named",
         "            (BindingMode::Consume, claim)\n        })\n        .collect();\n    let as_named")),
    "marked-field-refuses-a-repeat": _repeat_mutant(
        "finish Same FieldMarked",
        (EXECUTOR, "        && !resolve::holds_the_same_request(\n"
         "            &host.load(slot.key()).map_err(super::host_failure)?,\n"
         "            call,\n"
         "        )\n", "")),
    "marked-field-reads-a-failure-as-none": _repeat_mutant(
        "finish Same FieldMarked Read(1)",
        (EXECUTOR, "&host.load(slot.key()).map_err(super::host_failure)?,",
         "&host.load(slot.key()).unwrap_or_default(),")),
    "ended-access-answers-a-failed-read": _repeat_mutant(
        "settle Same TargetForbidden Read(1)",
        (AUTHORITY, "let Ok(state) = host.load(record_key) else {\n        return error;\n    };",
         "let Ok(state) = host.load(record_key) else {\n"
         "        return typed(ACCESS_ENDED, RefusalCategory::Permission, ACCESS_ENDED_MESSAGE);\n    };")),
    "opened-outcome-is-not-told": _repeat_mutant(
        "pay_too_much cleared Same",
        (CONFIDENTIAL, "    if told.is_err() {\n        opening.authorizer.tells_refused_outcome();\n    }\n", "")),
    "projection-reads-a-failure-as-the-first-version": _repeat_mutant(
        "pay_too_much cleared Empty RaceThenProjectionRead",
        (CONFIDENTIAL, ".or_else(|| host.load(record_key).ok().map(|state| state.version))",
         ".or_else(|| Some(host.load(record_key).map_or(crate::cell_host::FactVersion(1), |state| state.version)))")),
    "retry-forgets-a-saved-repeat": _repeat_mutant(
        "open Empty IdTaken SavedBeforeRetry",
        (EXECUTOR, "Ok(Some(_)) | Err(_) if !vacant.reached()", "Err(_) if !vacant.reached()")),
    "retry-answers-after-reaching-the-store": _repeat_mutant(
        "open Empty IdTaken",
        (EXECUTOR, "Ok(Some(_)) | Err(_) if !vacant.reached() && captured.is_none()",
         "Ok(Some(_)) | Err(_) if captured.is_none()")),
    "plan-skips-its-claims": (
        "call_plan", "exact_retries_replay_before_authorization_and_stale_coverage_refuses",
        "right: Err(DeltaDigestUnbound)",
        ((PLAN, "            delta,\n            earlier: None,",
          "            delta: ClaimDeltaShape { consume: 0, produce: 0, pin: 0 },\n            earlier: None,"),)),
    "plan-publishes-over-a-used-slot": (
        "call_plan", "a_call_is_published_only_in_its_own_slot_and_with_an_exact_text", "a used slot at 1",
        ((PUBLICATION, "if call.expected != FactVersion::ABSENT\n                || call.mutation",
          "if call.mutation"),)),
}

def _keep_a_slot(outside, inside):
    return ("\nfn _keep_a_slot<H: CellHost + ?Sized>(\n"
            "    slot: &CallSlot, host: &H, record: &ActionCallRecord, delta: &norn_ir::v2::claims::ClaimDelta,\n"
            ") {\n"
            f"    {outside}\n"
            "    resolve::attempt(|attempt| {\n"
            f"        {inside}\n"
            "        if let Ok(read) = slot.read(attempt, host) {\n"
            "            kept.push(read.resolve(host, record, delta, delta));\n"
            "        }\n"
            "    });\n"
            "}\n")


def _plan_with(slot):
    return ("\nfn _plan_with_another_slot<'a, H: CellHost + ?Sized>(\n"
            f"    plan: V2CommitPlan<'a, H>, slot: &'a {slot},\n"
            ") -> V2CommitPlan<'a, H> {\n"
            "    V2CommitPlan { slot, ..plan }\n"
            "}\n")


def _release(calls):
    return ("\nfn _release<H: CellHost + ?Sized>(repeat: resolve::PendingRepeat<'_>, host: &H) -> bool {\n"
            f"    {calls}\n"
            "}\n")


def _read_a_repeat(module):
    return (f"\nfn _read_a_repeat<'a>(repeat: &'a {module}PendingRepeat<'_>) -> &'a ActionCallRecord {{\n"
            "    &repeat.record\n"
            "}\n")


def _make_a_slot(module):
    return (f"\nfn _make_a_slot<'id>(slot: CallSlot) -> {module}VacantSlot<'id> {{\n"
            f"    {module}VacantSlot {{ slot, form: loop {{}}, attempt: std::marker::PhantomData }}\n"
            "}\n")


REPEAT_COMPILE_FAIL = {
    "plan-takes-a-slot-nobody-read": (
        "E0308", (EXECUTOR, _plan_with("CallSlot")), (EXECUTOR, _plan_with("resolve::VacantSlot<'a>"))),
    "slot-outlives-its-attempt": (
        "E0521", (EXECUTOR, _keep_a_slot("let mut kept = Vec::new();", "")),
        (EXECUTOR, _keep_a_slot("", "let mut kept = Vec::new();"))),
    "repeat-read-before-its-release": (
        "E0616", (EXECUTOR, _read_a_repeat("resolve::")), (RESOLVE, _read_a_repeat(""))),
    "repeat-released-twice": (
        "E0382", (EXECUTOR, _release("repeat.release(host).is_ok() && repeat.release(host).is_ok()")),
        (EXECUTOR, _release("repeat.release(host).is_ok()"))),
    "slot-made-outside-its-module": (
        "E0451", (EXECUTOR, _make_a_slot("resolve::")), (RESOLVE, _make_a_slot(""))),
}


EVOLUTION_ENGINE_RUNTIME = {
    "cell-engine-release-skip-downgrade-gate": (
        "cell_engine_release", "engine_release_admit_and_export_delegate_to_verified_kernel_gate",
        "export admit must refuse engine downgrade",
        ((CELL_ENGINE_RELEASE,
          "let admitted = AdmittedEngineRelease::order(cell, to_window(engine))",
          "let effective = if cell > engine.reads_through { engine.storage } else { cell };\n"
          "    let admitted = AdmittedEngineRelease::order(effective, to_window(engine))"),)),
    "cell-engine-release-skip-stamp-format-gate": (
        "cell_engine_release", "engine_release_admit_and_export_delegate_to_verified_kernel_gate",
        "store open must refuse unknown stamp format",
        ((CELL_ENGINE_RELEASE,
          "format: &s.format,",
          "format: STAMP_FORMAT,"),)),
    "kernel-admitted-release-skip-downgrade-check": (
        "evolution_bounds", "admitted_engine_release_agrees_with_window_order",
        "engine downgrade must be refused",
        ((KERNEL_LIMITS,
          "match order_engine_storage(cell, engine.to_core()) {",
          "let effective = if cell > engine.reads_through { engine.storage } else { cell };\n"
          "        match order_engine_storage(effective, engine.to_core()) {"),)),
    "kernel-envelope-bytes-skip-core-bound": (
        "evolution_bounds", "envelope_bytes_and_slice_meter_enforce_bounds_and_sticky_refusal",
        "oversized envelope must be refused",
        ((KERNEL_LIMITS,
          "match check_envelope_bound(limits.max_output_bytes, serialized_bytes) {",
          "match check_envelope_bound(u64::MAX, serialized_bytes) {"),)),
}
EVOLUTION_CLI_RUNTIME = {
    "pack-lock-skip-format-check": (
        "pack_lock", "compatible_source_bundle_enforces_format_and_pack_receipt",
        "an incoming pack lock with another format must be refused",
        ((PACK_LOCK_STORE,
          "if document.get(\"format\").and_then(Value::as_str) != Some(LOCK_FORMAT) {\n"
          "        return Err(format!(\"{LOCK_FILE} is not {LOCK_FORMAT}\"));\n"
          "    }",
          "let _ = document.get(\"format\");"),)),
    "pack-lock-skip-pack-receipt-digest-check": (
        "pack_lock", "compatible_source_bundle_enforces_format_and_pack_receipt",
        "drifted pack entry digest must be refused",
        ((PACK_LOCK_STORE,
          "if actual != expected_entry_digest {\n"
          "            return Err(format!(\n"
          "                \"{LOCK_FILE}: pack `{pack}` digest `{actual}` does not match receipt digest `{expected_entry_digest}`\"\n"
          "            ));\n"
          "        }",
          "let _ = (actual, expected_entry_digest);"),)),
    "pack-lock-skip-apply-receipt-revalidation": (
        "pack_lock", "compatible_source_bundle_enforces_format_and_pack_receipt",
        "apply must verify staged pack receipt format before writing files",
        ((PACK_LOCK_MOD,
          "let current_bundle = store::CompatibleSourceBundle::read_required(root, store::LOCK_FORMAT)?;\n"
          "    current_bundle.verify_pack_receipt(pack, &pending.lock_format, &pending.entry)?;\n"
          "    let staged = pending.staged_tree(root)?;\n"
          "    let local = root.read_tree(&entry.target)?;",
          "let staged = pending.staged_tree(root)?;\n"
          "    let local = root.read_tree(&entry.target)?;"),)),
    "pack-lock-skip-resume-receipt-revalidation": (
        "pack_lock", "compatible_source_bundle_enforces_format_and_pack_receipt",
        "resume must verify staged pack receipt format before updating lock",
        ((PACK_LOCK_MOD,
          "let current_bundle = store::CompatibleSourceBundle::read_required(root, store::LOCK_FORMAT)?;\n"
          "    current_bundle.verify_pack_receipt(pack, &pending.lock_format, &pending.entry)?;\n"
          "    let staged = pending.staged_tree(root)?;\n"
          "    if pending.installed.as_deref()",
          "let staged = pending.staged_tree(root)?;\n"
          "    if pending.installed.as_deref()"),)),
}


EVOLUTION_CLI_COMPILE_FAIL = (
    ("pack-lock-compile-fail-0-E0451", PACK_LOCK_MOD, "E0451",
     "\n#[cfg(test)]\n"
     "fn _pack_lock_compatible_source_bundle_privacy_probe() -> store::CompatibleSourceBundle {\n"
     "    store::CompatibleSourceBundle {\n"
     "        format: store::LOCK_FORMAT,\n"
     "        entry_digests: std::collections::BTreeMap::<String, String>::new(),\n"
     "        sources: Vec::<PathBuf>::new(),\n"
     "    }\n"
     "}\n"),
    ("pack-lock-compile-fail-1-E0616", PACK_LOCK_MOD, "E0616",
     "\n#[cfg(test)]\n"
     "fn _pack_lock_compatible_source_bundle_field_privacy_probe(\n"
     "    bundle: &store::CompatibleSourceBundle,\n"
     ") -> usize {\n"
     "    bundle.entry_digests.len()\n"
     "}\n"),
)


def evolution_compile_fail_examples():
    examples = re.findall(r"```compile_fail,(E\d+)\n(.*?)\n```", (ROOT / KERNEL_LIMITS).read_text(), re.S)
    expected_codes = ["E0451", "E0616", "E0451", "E0616"]
    if [code for code, _ in examples] != expected_codes:
        raise ValueError(f"incomplete evolution compile_fail controls: {[code for code, _ in examples]}")
    return examples


def resolve_norn_kernel_library(stdout):
    library = None
    directories = set()
    for line in stdout.splitlines():
        record = json.loads(line)
        if record.get("reason") != "compiler-artifact":
            continue
        for filename in record["filenames"]:
            path = Path(filename)
            if path.suffix not in {".rlib", ".rmeta", ".so"}:
                continue
            directories.add(path.parent)
            if (path.parent / "deps").is_dir():
                directories.add(path.parent / "deps")
            if record["target"]["name"] in {"norn-kernel", "norn_kernel"} and path.suffix == ".rlib":
                if library is not None and not library.samefile(path):
                    raise ValueError(f"ambiguous norn_kernel artifacts: {library}, {path}")
                library = path.resolve(strict=True)
    if library is None:
        raise ValueError("missing norn_kernel rlib artifact")
    search = [arg for directory in sorted(directories) for arg in ("-L", f"dependency={directory}")]
    return library, search


def runtime_material():
    paths = {source for _, _, source in SUITES.values()}
    mutants, rejected = {}, {}
    for name, (suite, test, failure, edits) in ENGINE_RUNTIME.items():
        changed_files = {}
        for path, before, after in edits:
            source = changed_files.get(path) or (ROOT / path).read_text()
            if source.count(before) != 1 or before == after:
                raise ValueError(f"{name}: mutation site changed")
            changed_files[path] = source.replace(before, after)
        paths.update(changed_files)
        mutants[name] = changed_files
        rejected[name] = {"test": SUITES[suite][1] + test, "failure": failure,
                          "mutant_sha256": {path: sha(text.encode()) for path, text in sorted(changed_files.items())}}
    for name, (code, *probes) in REPEAT_COMPILE_FAIL.items():
        paths.update(path for path, _ in probes)
        (path, refused), (twin_path, accepted) = probes
        rejected[name] = {
            "failure": code,
            "mutant_sha256": {path: sha(((ROOT / path).read_text() + refused).encode())},
            "compiling_twin_sha256": {twin_path: sha(((ROOT / twin_path).read_text() + accepted).encode())},
        }
    return {"inputs_sha256": {path: sha((ROOT / path).read_bytes()) for path in sorted(paths)},
            "rejected_mutants": rejected}, mutants


def check_repeat_compile_fail(work, build):
    def compiled(snippets):
        try:
            for path, snippet in snippets:
                with (work / path).open("a") as source:
                    source.write(snippet)
            return build()
        finally:
            for path, _ in snippets:
                (work / path).write_bytes((ROOT / path).read_bytes())

    twins = compiled([twin for _, _, twin in REPEAT_COMPILE_FAIL.values()])
    if twins.returncode:
        raise ValueError(f"a permitted use did not compile\n{twins.stdout}{twins.stderr}")
    for name, (code, refused, _) in REPEAT_COMPILE_FAIL.items():
        probe = compiled([refused])
        if probe.returncode != 101 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
            raise ValueError(f"{name}: expected only {code}\n{probe.stdout}{probe.stderr}")
        print(f"rejected {name} with {code}", file=sys.stderr)


def _evolution_suite_material(suites, runtime_specs):
    paths = {source for _, _, source in suites.values()}
    mutants, rejected = {}, {}
    for name, (suite, test, failure, edits) in runtime_specs.items():
        changed_files = {}
        for path, before, after in edits:
            source = changed_files.get(path) or (ROOT / path).read_text()
            if source.count(before) != 1 or before == after:
                raise ValueError(f"{name}: mutation site changed")
            changed_files[path] = source.replace(before, after)
        paths.update(changed_files)
        mutants[name] = changed_files
        rejected[name] = {"test": suites[suite][1] + test, "failure": failure,
                          "mutant_sha256": {path: sha(text.encode()) for path, text in sorted(changed_files.items())}}
    return paths, mutants, rejected


def evolution_engine_runtime_material():
    paths, mutants, rejected = _evolution_suite_material(EVOLUTION_ENGINE_SUITES, EVOLUTION_ENGINE_RUNTIME)
    paths.add(KERNEL_LIMITS)
    for idx, (code, example) in enumerate(evolution_compile_fail_examples()):
        rejected[f"evolution-compile-fail-{idx}-{code}"] = {
            "mutant_sha256": sha(example.encode()),
            "failure": code,
        }
    return {"inputs_sha256": {path: sha((ROOT / path).read_bytes()) for path in sorted(paths)},
            "rejected_mutants": rejected}, mutants


def evolution_cli_runtime_material():
    paths, mutants, rejected = _evolution_suite_material(EVOLUTION_CLI_SUITES, EVOLUTION_CLI_RUNTIME)
    for name, path, code, snippet in EVOLUTION_CLI_COMPILE_FAIL:
        paths.add(path)
        rejected[name] = {
            "mutant_sha256": sha(((ROOT / path).read_text() + snippet).encode()),
            "failure": code,
        }
    return {"inputs_sha256": {path: sha((ROOT / path).read_bytes()) for path in sorted(paths)},
            "rejected_mutants": rejected}, mutants


RUNTIME_PROFILE = "dev"
EVOLUTION_ENGINE_PROFILE = "dev"
EVOLUTION_CLI_PROFILE = None


def _cargo_test_command(cargo_args, target_dir, *, profile=None, tests=None, no_run=False):
    cmd = ["cargo", "test"]
    if profile is not None:
        cmd.extend(["--profile", profile])
    if no_run:
        cmd.append("--no-run")
    cmd.extend(["--locked", *cargo_args, "--target-dir", str(target_dir)])
    if tests is not None:
        cmd.extend(["--", "--exact", *tests])
    return cmd


CACHE_CREDENTIAL_ENV_KEYS = (
    "ACTIONS_ID_TOKEN_REQUEST_URL",
    "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "NORN_MBX_BUCKET",
    "NORN_MBX_ENDPOINT",
    "NORN_MBX_MODE",
    "NORN_MBX_NAMESPACE",
    "MBX_REMOTE_URL",
    "MBX_REMOTE_MODE",
    "MBX_REMOTE_NAMESPACE",
    "MBX_REMOTE_S3_ENDPOINT",
    "MBX_REMOTE_S3_REGION",
    "MBX_REMOTE_S3_FORCE_PATH_STYLE",
    "MBX_REMOTE_TRUST_WRITES",
    "MBX_STATS_REPORT",
    "NORN_SCCACHE_BUCKET",
    "NORN_SCCACHE_ENDPOINT",
    "NORN_SCCACHE_KEY_ID",
    "NORN_SCCACHE_SECRET",
)


CACHE_CREDENTIAL_ENV_PREFIXES = (
    "ACTIONS_ID_TOKEN_REQUEST_",
    "AWS_",
    "NORN_MBX_",
    "MBX_REMOTE_",
    "NORN_SCCACHE_",
)


def _strip_mbx_incompatible_rustflags(flags):
    tokens = flags.split()
    kept = []
    i = 0
    while i < len(tokens):
        token = tokens[i]
        if token in ("-Clinker-features=-lld", "-Clink-arg=-fuse-ld=mold"):
            i += 1
            continue
        if token == "-C" and i + 1 < len(tokens) and tokens[i + 1] in ("linker-features=-lld", "link-arg=-fuse-ld=mold"):
            i += 2
            continue
        kept.append(token)
        i += 1
    return " ".join(kept)


def _strip_cache_credentials(env):
    return {
        k: v
        for k, v in env.items()
        if k not in CACHE_CREDENTIAL_ENV_KEYS
        and not k.startswith(CACHE_CREDENTIAL_ENV_PREFIXES)
    }


def _clean_cargo_env(base=None, *, include_test_debug=True, incremental="1", disable_mbx_remote=False):
    env = _strip_cache_credentials(os.environ if base is None else base)
    env["CARGO_INCREMENTAL"] = incremental
    env["CARGO_PROFILE_DEV_DEBUG"] = "0"
    if include_test_debug:
        env["CARGO_PROFILE_TEST_DEBUG"] = "0"
    if disable_mbx_remote:
        env["MBX_REMOTE_URL"] = ""
        env["AWS_EC2_METADATA_DISABLED"] = "true"
    return env


def _prepare_cargo_envs(base=None, *, include_test_debug=True, enable_mbx=False):
    source = dict(os.environ if base is None else base)
    if enable_mbx and all(
        source.get(key) for key in ("NORN_MBX_BUCKET", "NORN_MBX_ENDPOINT", "AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY")
    ) and shutil.which("mbx", path=source.get("PATH")):
        build_env = {
            k: v
            for k, v in source.items()
            if not k.startswith("ACTIONS_ID_TOKEN_REQUEST_")
        }
        build_env["MBX_REMOTE_URL"] = f"s3://{source['NORN_MBX_BUCKET']}/mbx-oss"
        build_env["MBX_REMOTE_NAMESPACE"] = source.get("NORN_MBX_NAMESPACE") or "norn-oss-controls"
        build_env["MBX_REMOTE_MODE"] = source.get("NORN_MBX_MODE") or "read-only"
        build_env["MBX_REMOTE_S3_ENDPOINT"] = source["NORN_MBX_ENDPOINT"]
        build_env["MBX_REMOTE_S3_REGION"] = "auto"
        build_env["MBX_REMOTE_S3_FORCE_PATH_STYLE"] = "true"
        build_env["AWS_EC2_METADATA_DISABLED"] = "true"
        build_env["MBX_TARGET_VIEWS"] = "false"
        build_env["MBX_GC_MIN_FREE_SIZE"] = "4GiB"
        build_env["MBX_GC_MAX_SIZE"] = source.get("MBX_GC_MAX_SIZE") or "12GiB"
        build_env["MBX_DISPLAY"] = "plain"
        build_env["MBX_SUMMARY"] = "short"
        build_env["MBX_SHARED_INCREMENTAL"] = "false"
        build_env["CARGO_INCREMENTAL"] = "0"
        build_env["CARGO_PROFILE_DEV_DEBUG"] = "0"
        if include_test_debug:
            build_env["CARGO_PROFILE_TEST_DEBUG"] = "0"
        build_env["CARGO_PROFILE_TEST_LTO"] = "off"
        rustflags_key = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"
        if build_env.get(rustflags_key):
            cleaned = _strip_mbx_incompatible_rustflags(build_env[rustflags_key])
            if cleaned:
                build_env[rustflags_key] = cleaned
            else:
                build_env.pop(rustflags_key, None)
        try:
            subprocess.run(
                ["mbx", "setup", "--yes"],
                cwd=ROOT, env=build_env, check=True, text=True, capture_output=True, timeout=120,
            )
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired, OSError) as error:
            detail = getattr(error, "stderr", "") or str(error)
            print(f"::warning title=mbx setup fallback::continuing without mbx: {detail.strip()}", file=sys.stderr)
        else:
            home = build_env.get("HOME") or ""
            mbx_data = Path(build_env.get("XDG_DATA_HOME") or Path(home) / ".local/share") / "mbx"
            mbx_shim = mbx_data / "bin"
            mbx_cargo = mbx_shim / "cargo"
            if mbx_cargo.is_file() and os.access(mbx_cargo, os.X_OK):
                build_env["PATH"] = f"{mbx_shim}:{build_env.get('PATH', '')}"
                build_env["CARGO"] = str(mbx_cargo)
                print(
                    f"mbx remote cache enabled (mode={build_env['MBX_REMOTE_MODE']}, namespace={build_env['MBX_REMOTE_NAMESPACE']})",
                    file=sys.stderr,
                )
                run_env = _clean_cargo_env(
                    build_env,
                    include_test_debug=include_test_debug,
                    incremental="0",
                    disable_mbx_remote=True,
                )
                mutant_env = _clean_cargo_env(
                    build_env,
                    include_test_debug=include_test_debug,
                    incremental="1",
                    disable_mbx_remote=True,
                )
                mutant_env["MBX_SHARED_INCREMENTAL"] = "true"
                return build_env, run_env, mutant_env
    clean_env = _clean_cargo_env(source, include_test_debug=include_test_debug)
    if enable_mbx:
        clean_env["CARGO_PROFILE_TEST_LTO"] = "off"
    return clean_env, clean_env, clean_env


def read_inputs(path, suite):
    document = json.loads(Path(path).read_text(encoding="utf-8"))
    files = document.get("files")
    if document.get("schema") != 1 or document.get("suite") != suite or not isinstance(files, dict) or not files:
        raise ValueError(f"unsupported control inputs for {suite}")
    for name in files:
        if Path(name).is_absolute() or ".." in Path(name).parts:
            raise ValueError(f"control input leaves the repository: {name}")
    return files


def _stub_targets(manifest):
    package = manifest["package"]
    build = package.get("build")
    paths = [build] if isinstance(build, str) else []
    paths.append(manifest.get("lib", {}).get("path", "src/lib.rs"))
    for kind, folder in (("bin", "src/bin"), ("example", "examples"), ("test", "tests"), ("bench", "benches")):
        paths.extend(item.get("path", f"{folder}/{item['name']}.rs") for item in manifest.get(kind, ()))
    return paths


def checkout(work, files, required):
    for path, digest in files.items():
        data = (ROOT / path).read_bytes()
        if sha(data) != digest:
            raise ValueError(f"changed control input {path}")
        target = work / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    for path, digest in required.items():
        if files.get(path) != digest:
            raise ValueError(f"control input is not sealed: {path}")
    for member in tomllib.loads((work / "Cargo.toml").read_text())["workspace"]["members"]:
        if any(path.startswith(f"{member}/src/") for path in files):
            continue
        for path in _stub_targets(tomllib.loads((work / member / "Cargo.toml").read_text())):
            stub = work / member / path
            stub.parent.mkdir(parents=True, exist_ok=True)
            stub.touch(exist_ok=False)


def _log_mbx_summary(stderr_text):
    for line in stderr_text.splitlines():
        if "mbx" in line.lower() and ("hit" in line.lower() or "miss" in line.lower() or "cache" in line.lower()):
            print(line, file=sys.stderr)


def check_runtime(work, files):
    material, mutants = runtime_material()
    checkout(work, files, material["inputs_sha256"])
    build_env, run_env, mutant_env = _prepare_cargo_envs(enable_mbx=True)

    def cargo(suite, tests=None, *, no_run=False, env=run_env):
        return subprocess.run(
            _cargo_test_command(
                SUITES[suite][0],
                work / "target",
                profile=RUNTIME_PROFILE,
                tests=tests,
                no_run=no_run,
            ),
            cwd=work, env=env, text=True, capture_output=True, timeout=1800,
        )

    build_times = {}
    for suite in SUITES:
        build_started = time.monotonic()
        build = cargo(suite, no_run=True, env=build_env)
        build_times[suite] = time.monotonic() - build_started
        _log_mbx_summary(build.stderr)
        if build.returncode:
            raise ValueError(f"{suite}: clean engine build did not succeed\n{build.stdout}{build.stderr}")
    for suite, (cargo_args, prefix, _) in SUITES.items():
        tests = sorted({prefix + test for owner, test, *_ in ENGINE_RUNTIME.values() if owner == suite})
        test_started = time.monotonic()
        clean = cargo(suite, tests, env=run_env)
        test_elapsed = time.monotonic() - test_started
        if clean.returncode or f"test result: ok. {len(tests)} passed; 0 failed;" not in clean.stdout:
            raise ValueError(f"{suite}: clean engine did not pass\n{clean.stdout}{clean.stderr}")
        print(
            f"runtime clean {suite} ({cargo_args[1]}): build={build_times[suite]:.1f}s test={test_elapsed:.1f}s",
            file=sys.stderr,
        )
    mutants_started = time.monotonic()
    for name, changed_files in mutants.items():
        test, failure = (material["rejected_mutants"][name][key] for key in ("test", "failure"))
        mutant_started = time.monotonic()
        try:
            for path, text in changed_files.items():
                (work / path).write_text(text)
            result = cargo(ENGINE_RUNTIME[name][0], [test], env=mutant_env)
        finally:
            for path in changed_files:
                (work / path).write_bytes((ROOT / path).read_bytes())
        if (result.returncode != 101 or failure not in result.stdout
                or f"test {test} ... FAILED" not in result.stdout or "0 passed; 1 failed;" not in result.stdout):
            raise ValueError(f"{name}: expected {test} to reject this change\n{result.stdout}{result.stderr}")
        print(f"rejected {name} in {test} ({time.monotonic() - mutant_started:.1f}s)", file=sys.stderr)
    print(f"runtime mutants total: {time.monotonic() - mutants_started:.1f}s ({len(mutants)} mutants)", file=sys.stderr)
    check_repeat_compile_fail(work, lambda: cargo("repeats", no_run=True, env=mutant_env))
    return material


def _run_evolution_clean_and_mutants(
    work, build_env, run_env, mutant_env, suites, runtime_specs, material, mutants, after_clean, *, profile=None,
):
    def cargo(suite, tests=None, *, no_run=False, env=run_env):
        return subprocess.run(
            _cargo_test_command(
                suites[suite][0],
                work / "target",
                profile=profile,
                tests=tests,
                no_run=no_run,
            ),
            cwd=work, env=env, text=True, capture_output=True, timeout=1800,
        )

    built_args = set()
    build_times = {}
    for suite, (cargo_args, _, _) in suites.items():
        if cargo_args in built_args:
            build_times[suite] = 0.0
            continue
        build_started = time.monotonic()
        build = cargo(suite, no_run=True, env=build_env)
        build_times[suite] = time.monotonic() - build_started
        _log_mbx_summary(build.stderr)
        if build.returncode:
            raise ValueError(f"{suite}: clean evolution build did not succeed\n{build.stdout}{build.stderr}")
        built_args.add(cargo_args)
    for suite, (cargo_args, prefix, _) in suites.items():
        tests = sorted({prefix + test for owner, test, *_ in runtime_specs.values() if owner == suite})
        test_started = time.monotonic()
        clean = cargo(suite, tests, env=run_env)
        test_elapsed = time.monotonic() - test_started
        if clean.returncode or f"test result: ok. {len(tests)} passed; 0 failed;" not in clean.stdout:
            raise ValueError(f"{suite}: clean evolution runtime did not pass\n{clean.stdout}{clean.stderr}")
        print(
            f"evolution clean {suite} ({cargo_args[1]}): build={build_times[suite]:.1f}s test={test_elapsed:.1f}s",
            file=sys.stderr,
        )
    after_clean()
    mutants_started = time.monotonic()
    for name, changed_files in mutants.items():
        test, failure = (material["rejected_mutants"][name][key] for key in ("test", "failure"))
        mutant_started = time.monotonic()
        try:
            for path, text in changed_files.items():
                (work / path).write_text(text)
            result = cargo(runtime_specs[name][0], [test], env=mutant_env)
        finally:
            for path in changed_files:
                (work / path).write_bytes((ROOT / path).read_bytes())
        if (result.returncode != 101 or failure not in result.stdout
                or f"test {test} ... FAILED" not in result.stdout or "0 passed; 1 failed;" not in result.stdout):
            raise ValueError(f"{name}: expected {test} to reject this change\n{result.stdout}{result.stderr}")
        print(f"rejected {name} in {test} ({time.monotonic() - mutant_started:.1f}s)", file=sys.stderr)
    print(f"evolution mutants total: {time.monotonic() - mutants_started:.1f}s ({len(mutants)} mutants)", file=sys.stderr)
    return material


def check_evolution_engine_runtime(work, files):
    material, mutants = evolution_engine_runtime_material()
    compile_fail_examples = evolution_compile_fail_examples()
    checkout(work, files, material["inputs_sha256"])
    build_env, run_env, mutant_env = _prepare_cargo_envs(enable_mbx=True)

    def run_kernel_compile_fail():
        doc = subprocess.run(
            ["cargo", "test", "--profile", EVOLUTION_ENGINE_PROFILE, "--locked", "-p", "norn-cell", "-p", "norn-kernel",
             "--doc", "limits::", "--target-dir", str(work / "target")],
            cwd=work, env=run_env, text=True, capture_output=True, timeout=1800,
        )
        if doc.returncode or f"test result: ok. {len(compile_fail_examples)} passed; 0 failed;" not in doc.stdout:
            raise ValueError(f"evolution limits compile-fail doctests failed\n{doc.stdout}{doc.stderr}")
        kernel_build = subprocess.run(
            ["cargo", "test", "--profile", EVOLUTION_ENGINE_PROFILE, "--no-run", "--lib", "--locked",
             "-p", "norn-cell", "-p", "norn-kernel", "--target-dir", str(work / "target"),
             "--message-format=json-render-diagnostics"],
            cwd=work, env=run_env, check=True, text=True, stdout=subprocess.PIPE, timeout=1800,
        )
        kernel_lib, kernel_search = resolve_norn_kernel_library(kernel_build.stdout)
        for idx, (code, example) in enumerate(compile_fail_examples):
            probe = subprocess.run(
                ["rustc", "--edition=2024", "--crate-type=lib", "--emit=metadata",
                 *kernel_search, "--extern", f"norn_kernel={kernel_lib}", "-"],
                input=example, cwd=work, env=run_env, text=True, capture_output=True, timeout=120,
            )
            if probe.returncode != 1 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
                raise ValueError(f"evolution-compile-fail-{idx}: expected only {code}\n{probe.stderr}")
            print(f"rejected evolution-compile-fail-{idx} with {code}", file=sys.stderr)

    return _run_evolution_clean_and_mutants(
        work, build_env, run_env, mutant_env, EVOLUTION_ENGINE_SUITES, EVOLUTION_ENGINE_RUNTIME, material, mutants,
        run_kernel_compile_fail, profile=EVOLUTION_ENGINE_PROFILE,
    )


def check_evolution_cli_runtime(work, files):
    material, mutants = evolution_cli_runtime_material()
    checkout(work, files, material["inputs_sha256"])
    build_env, run_env, mutant_env = _prepare_cargo_envs(enable_mbx=True)

    def run_cli_compile_fail():
        for name, path, code, snippet in EVOLUTION_CLI_COMPILE_FAIL:
            try:
                (work / path).write_text((ROOT / path).read_text() + snippet)
                probe = subprocess.run(
                    ["cargo", "test", "--no-run", "--locked", "-p", "norn-pack-lock", "--lib",
                     "--color=never", "--target-dir", str(work / "target")],
                    cwd=work, env=run_env, text=True, capture_output=True, timeout=1800,
                )
            finally:
                (work / path).write_bytes((ROOT / path).read_bytes())
            if probe.returncode != 101 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
                raise ValueError(f"{name}: expected only {code}\n{probe.stdout}{probe.stderr}")
            print(f"rejected {name} with {code}", file=sys.stderr)

    return _run_evolution_clean_and_mutants(
        work, build_env, run_env, mutant_env, EVOLUTION_CLI_SUITES, EVOLUTION_CLI_RUNTIME, material, mutants,
        run_cli_compile_fail, profile=EVOLUTION_CLI_PROFILE,
    )


CELL = "crates/norn-cell/src/"
DECISION = CELL + "store/decision.rs"
TEST = "suites::quantity_reservations::checked_batch_"
FORMAL = {
    name: (symbol, fault[0], fault[1])
    for symbol, (_, faults) in LOCAL_COMPOSITIONS["checked_batch"].queries.items()
    for name, fault in faults.items()
}
CHECKED = CELL + "store/checked.rs"
GLUE = {
    "submission": ("unbound submission accepted", [
        (CHECKED, "proof.validate(submitted, base)?;", ""),
    ]),
    "receipt": ("wrong receipt accepted", [
        (CHECKED, "proof.check_receipt(body)?;", ""),
    ]),
    "internal": ("internal writes accepted", [
        (CHECKED, "retained || (!host && recordless)", "true"),
    ]),
    "operations": ("substituted writes accepted", [
        (CHECKED, "ops.writes == submitted.writes", "true"),
    ]),
    "snapshot": ("intervening commit ignored", [
        (CELL + "host.rs", "decision::fresh(self.base, base)", "decision::fresh(base, base)"),
    ]),
}
RUNTIME = {
    **GLUE,
    "rollback": ("partial write escaped", [
        (CELL + "write.rs", "let (ty, key) = write.target();\n            let derived:",
         'if written.len() == 1 { return Err(CellError::Engine("write fault".into())); }\n'
         '            let (ty, key) = write.target();\n            let derived:'),
        (CELL + "engine.rs", "tx.rollback().map_err(CellError::from)?;",
         "tx.commit().map_err(CellError::from)?;"),
    ]),
    "retry": ("retry changed store", [
        (CELL + "host.rs", "let linked = if matches!(outcome, CommitOutcome::Replayed(_)) {",
         """let linked = if matches!(outcome, CommitOutcome::Replayed(_)) {
                    let mut duplicate = commit;
                    for write in &mut duplicate.writes {
                        write.expected = version_of(&self.store.read(), &write.key).map_err(CommitError::Host)?;
                    }
                    self.commit_admitted(duplicate, CommitOptions::default())?;"""),
    ]),
    "conflict": ("wrong digest accepted", [
        (DECISION, "if recorded == incoming {", "if recorded == incoming || recorded != incoming {"),
    ]),
    "stale": ("stale overwrite accepted", [
        ("crates/norn-kernel/src/commit_versions.rs", "Ok(current) if current != expected",
         "Ok(current) if current != expected && current == expected"),
    ]),
}


def changed(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"mutation anchor drift: {old}")
    return source.replace(old, new)


def batch_material():
    paths = {CHECKED, CELL + "store.rs",
             "crates/norn-cell/tests/quantity_reservations.rs"}
    mutations, rejected = {}, {}
    for name, (reason, edits) in RUNTIME.items():
        changes = {path: changed((ROOT / path).read_text(), old, new) for path, old, new in edits}
        paths.update(changes)
        mutations[name] = changes
        rejected[name] = {"test": TEST + name, "failure": reason,
                          "mutants": {path: sha(text.encode()) for path, text in changes.items()}}
    examples = re.findall(r"```compile_fail,(E\d+)\n(.*?)\n```", (ROOT / CHECKED).read_text(), re.S)
    if [code for code, _ in examples] != ["E0451", "E0616"] or set(mutations) != set(FORMAL) | set(GLUE):
        raise ValueError("incomplete batch controls")
    for code, example in examples:
        rejected[code] = {"mutant_sha256": sha(example.encode()), "failure": code}
    return {"inputs": {path: sha((ROOT / path).read_bytes()) for path in sorted(paths)},
            "rejected_mutants": rejected}, mutations, examples


def resolve_norn_cell_library(stdout):
    library = None
    directories = set()
    for line in stdout.splitlines():
        record = json.loads(line)
        if record.get("reason") != "compiler-artifact":
            continue
        for filename in record["filenames"]:
            path = Path(filename)
            if path.suffix not in {".rlib", ".rmeta", ".so"}:
                continue
            directories.add(path.parent)
            if (path.parent / "deps").is_dir():
                directories.add(path.parent / "deps")
            if record["target"]["name"] in {"norn-cell", "norn_cell"} and path.suffix == ".rlib":
                if library is not None and not library.samefile(path):
                    raise ValueError(f"ambiguous norn_cell artifacts: {library}, {path}")
                library = path.resolve(strict=True)
    if library is None:
        raise ValueError("missing norn_cell rlib artifact")
    search = [arg for directory in sorted(directories) for arg in ("-L", f"dependency={directory}")]
    return library, search


def check_batch_runtime(work, files):
    evidence, mutations, examples = batch_material()
    checkout(work, files, evidence["inputs"])
    target = work / "target"
    build_env, run_env, mutant_env = _prepare_cargo_envs(include_test_debug=True, enable_mbx=True)
    command = [
        "cargo", "test", "--profile", "dev", "--locked", "-p", "norn-cell",
        "--target-dir", str(target),
    ]
    build_started = time.monotonic()
    clean_build = subprocess.run(
        [*command, "--no-run", "--lib"],
        cwd=work, env=build_env, text=True, capture_output=True, timeout=1800,
    )
    _log_mbx_summary(clean_build.stderr)
    if clean_build.returncode:
        raise ValueError(f"batch clean build failed\n{clean_build.stdout}{clean_build.stderr}")
    build = subprocess.run(
        ["cargo", "build", "--lib", "--locked", "-p", "norn-cell", "--target-dir", str(target),
         "--message-format=json-render-diagnostics"],
        cwd=work, env=build_env, check=True, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=1800,
    )
    _log_mbx_summary(build.stderr)
    build_elapsed = time.monotonic() - build_started
    print(f"batch clean (norn-cell): build={build_elapsed:.1f}s", file=sys.stderr)
    library, search = resolve_norn_cell_library(build.stdout)
    for mode, pattern, count in [("--lib", TEST, 11), ("--doc", "CheckedBatch", 2)]:
        run = subprocess.run([*command, mode, pattern], cwd=work, env=run_env, text=True, stdout=subprocess.PIPE, timeout=1800)
        print(run.stdout, file=sys.stderr)
        if run.returncode or f"test result: ok. {count} passed;" not in run.stdout:
            raise ValueError(f"expected {count} passing tests for {pattern}")
    for code, example in examples:
        probe = subprocess.run(["rustc", "--edition=2024", "--crate-type=lib", "--emit=metadata",
                                *search, "--extern", f"norn_cell={library}", "-"],
                               input=example, cwd=work, env=run_env, text=True, capture_output=True, timeout=120)
        if probe.returncode != 1 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
            raise ValueError(f"expected only {code}\n{probe.stderr}")
    mutants_started = time.monotonic()
    for name, edits in mutations.items():
        message = RUNTIME[name][0]
        mutant_started = time.monotonic()
        try:
            for path, data in edits.items():
                (work / path).write_text(data)
            run = subprocess.run([*command, "--lib", TEST + name, "--", "--exact"],
                                 cwd=work, env=mutant_env, text=True, capture_output=True, timeout=900)
            if (run.returncode != 101 or message not in run.stdout
                    or f"test {TEST}{name} ... FAILED" not in run.stdout
                    or "0 passed; 1 failed;" not in run.stdout):
                raise ValueError(run.stdout + run.stderr)
            print(f"rejected engine mutation {name} ({time.monotonic() - mutant_started:.1f}s)", file=sys.stderr)
        finally:
            for path in edits:
                (work / path).write_bytes((ROOT / path).read_bytes())
    print(f"batch mutants total: {time.monotonic() - mutants_started:.1f}s ({len(mutations)} mutants)", file=sys.stderr)
    return evidence


def bridge_function(source, symbol):
    declaration, = re.finditer(rf"\bfn {re.escape(symbol)}(?:<[^>\n]+>)?\(", source)
    start = source.index("\n    {", declaration.end())
    end = source.index("\n    }", start)
    return declaration.start(), start, end


def bridge_material(key):
    bridge = COMPOSITIONS[key]
    source = (ROOT / bridge.path).read_text()
    inputs = {file: sha((ROOT / file).read_bytes()) for file in bridge.files}
    queries, mutants, rejected = {}, {}, {}
    for symbol, (mode, faults) in bridge.queries.items():
        declaration, start, end = bridge_function(source, symbol)
        statement = source[declaration:start]
        if "ensures" not in statement or (mode == "exec" and not faults):
            raise ValueError(f"{key}: no contract or mutations for {symbol}")
        queries[symbol] = {"mode": mode, "statement_sha256": sha(statement.encode())}
        if key == "checked_batch":
            _, start, end = bridge_function(source, "transaction")
        for name, edit in faults.items():
            if isinstance(edit, ModelFault):
                _, left, right = bridge_function(source, edit.target)
                old, new = edit.before, edit.after
            else:
                left, right = start, end
                old, new = edit
            implementation = source[left:right]
            if implementation.count(old) != 1 or old == new or name in mutants:
                raise ValueError(f"{name}: missing, inert or ambiguous handoff control")
            changed = source[:left] + implementation.replace(old, new) + source[right:]
            mutants[name] = changed
            rejected[name] = {"function": symbol, "mutant_sha256": sha(changed.encode())}
    return {
        "link": bridge.link, "scope": bridge.scope, "inputs_sha256": inputs,
        "queries": queries, "rejected_mutants": rejected,
        "assumptions": list(bridge.assumptions), "open_steps": list(bridge.open_steps),
        "implementation_correspondence": "structural",
    }, mutants


def check_bridge_queries(file, response, expected):
    result = response["verification-results"]
    if (result["success"] is not True or result["is-verifying-entire-crate"] is not True
            or result["encountered-error"] is not False or result["encountered-vir-error"] is not False
            or result["errors"] != 0 or type(result["verified"]) is not int
            or result["verified"] < len(expected) or not expected):
        raise ValueError(f"{file.name}: incomplete handoff proof")
    modes = {}
    for module in response["times-ms"]["smt"]["smt-run-module-times"]:
        for query in module["function-breakdown"]:
            name = query["function"].removeprefix(file.stem + "::")
            if query["success"] is not True or name in modes:
                raise ValueError(f"{file.name}: failed or ambiguous verification for {name}")
            if name in expected:
                modes[name] = query.get("mode:")
    if modes != {name: item["mode"] for name, item in expected.items()}:
        raise ValueError(f"{file.name}: incorrect or missing handoff queries {modes}")


class ControlFailures(RuntimeError):
    def __init__(self, failures):
        self.failures = failures
        details = "\n".join(
            f"{name}\n{detail.rstrip()}" for name, detail in failures
        )
        super().__init__(f"{len(failures)} independent engine proof control job(s) failed\n{details}")


def run_engine_runtime(work, files):
    try:
        runtime = check_runtime(work / "workspace", files)
    except Exception:
        raise ControlFailures([("runtime mutations", traceback.format_exc())])
    return {"scope": "sampled runtime mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "runtime": runtime}


def run_match_runtime(work, files):
    try:
        match_results = check_match(work / "workspace", files)
    except Exception:
        raise ControlFailures([("match runtime", traceback.format_exc())])
    return {"scope": "sampled match runtime mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "match_runtime": match_results}


def run_batch_runtime(work, files):
    try:
        batch_results = check_batch_runtime(work / "workspace", files)
    except Exception:
        raise ControlFailures([("checked batch runtime", traceback.format_exc())])
    return {"scope": "sampled checked batch runtime mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "batch_runtime": batch_results}


def run_evolution_engine_runtime(work, files):
    try:
        evolution_results = check_evolution_engine_runtime(work / "workspace", files)
    except Exception:
        raise ControlFailures([("evolution engine runtime", traceback.format_exc())])
    return {"scope": "sampled evolution engine runtime mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "evolution_engine_runtime": evolution_results}


def run_evolution_cli_runtime(work, files):
    try:
        evolution_results = check_evolution_cli_runtime(work / "workspace", files)
    except Exception:
        raise ControlFailures([("evolution cli runtime", traceback.format_exc())])
    return {"scope": "sampled evolution cli runtime mutations", "policy_sha256": sha(POLICY.read_bytes()),
            "evolution_cli_runtime": evolution_results}


def run(work, mode, files):
    if mode == "engine-runtime":
        return run_engine_runtime(work, files)
    if mode == "match-runtime":
        return run_match_runtime(work, files)
    if mode == "batch-runtime":
        return run_batch_runtime(work, files)
    if mode == "evolution-engine-runtime":
        return run_evolution_engine_runtime(work, files)
    if mode == "evolution-cli-runtime":
        return run_evolution_cli_runtime(work, files)
    raise ValueError(f"unsupported controls mode: {mode}")


def parse_mode(argv):
    if argv == ["--engine-runtime"]:
        return "engine-runtime"
    if argv == ["--match-runtime"]:
        return "match-runtime"
    if argv == ["--batch-runtime"]:
        return "batch-runtime"
    if argv == ["--evolution-engine-runtime"]:
        return "evolution-engine-runtime"
    if argv == ["--evolution-cli-runtime"]:
        return "evolution-cli-runtime"
    raise ValueError(
        "usage: controls.py <--engine-runtime|--match-runtime|--batch-runtime|"
        "--evolution-engine-runtime|--evolution-cli-runtime> --inputs <file>"
    )


def parse_arguments(argv):
    if len(argv) != 3 or argv[1] != "--inputs" or not argv[2]:
        parse_mode([])
    return parse_mode(argv[:1]), argv[2]


def main(argv=None):
    try:
        mode, inputs = parse_arguments(sys.argv[1:] if argv is None else argv)
    except ValueError as error:
        print(str(error), file=sys.stderr)
        return 2
    work_dir = os.environ.get("NORN_CONTROLS_WORK_DIR")
    try:
        files = read_inputs(inputs, mode)
        if work_dir:
            base = Path(work_dir)
            if not base.is_absolute():
                raise ValueError(f"controls work directory must be absolute: {base}")
            if base.exists() or base.is_symlink():
                raise ValueError(f"controls work directory already exists: {base}")
            base.mkdir(parents=True, exist_ok=False)
            try:
                report = run(base, mode, files)
            finally:
                shutil.rmtree(base, ignore_errors=True)
        else:
            with tempfile.TemporaryDirectory() as tmp:
                report = run(Path(tmp), mode, files)
    except (ControlFailures, ValueError) as error:
        print(str(error), file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
