#!/usr/bin/env bash
export PYTHONSAFEPATH=1
export PYTHONDONTWRITEBYTECODE=1
set -euo pipefail
PYTHONPYCACHEPREFIX=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/norn-pycache.XXXXXX")
export PYTHONPYCACHEPREFIX
python3 -c 'import sys; sys.exit(0 if sys.flags.safe_path and sys.dont_write_bytecode and sys.pycache_prefix else 1)' || { echo "Python isolation not honoured" >&2; exit 1; }
source scripts/ci/task-env.sh
guard_dir="$PWD/crates/norn-skeleton-guard"
guard_target=(--target-dir "$guard_dir/target")
norn_guard="$guard_dir/target/release/norn-gate"
# Local only. The caller supplies an isolated network namespace and a built filter.
if [[ ${1:-} == --admission ]]; then
  python3 -I - "${2:?pass the migrate_fork_ids executable}" <<'PYTHON'
"""Check the declaration filter against the real module and alias controls."""
from pathlib import Path
import subprocess
import sys


def migrate(source):
    return subprocess.check_output([sys.argv[1]], input=source)


module = Path("crates/norn-cell/src/fork_evidence.rs").read_bytes()
legacy = module.replace(b"pub cell_id: CellId,", b"pub cell_id: String,")
if legacy == module or migrate(legacy) != module or migrate(module) != module:
    raise SystemExit("fork identity migration drift")

fixture = """// λ ForkCommitEvidence { cell_id: String }
use norn_ir::cell_id::CellId;
pub use ForkCommitEvidence as Export;
type Card = SimulatedDecisionCardEvidence;
struct Other { cell_id: String }
mod generated { pub struct ForkCommitEvidence { pub cell_id: String } }
pub struct ForkCommitEvidence { pub cell_id: /* keep */ TYPE }
pub struct SimulatedDecisionCardEvidence { pub cell_id: TYPE }
""".encode()
for declaration, name in [(b"use norn_ir::cell_id::CellId;", b"CellId"),
                          (b"pub use norn_ir::cell_id::CellId as Identity;", b"Identity")]:
    case = fixture.replace(b"use norn_ir::cell_id::CellId;", declaration)
    expected = case.replace(b"TYPE", name)
    if migrate(case.replace(b"TYPE", b"String")) != expected or migrate(expected) != expected:
        raise SystemExit("alias, re-export or trivia drift")
for bad in (b"", b"use norn_ir::cell_id::CellId as String;",
            b"use norn_ir::cell_id::CellId; use norn_ir::cell_id::CellId as Alias;"):
    case = fixture.replace(b"use norn_ir::cell_id::CellId;", bad).replace(b"TYPE", b"String")
    result = subprocess.run([sys.argv[1]], input=case, capture_output=True, check=False)
    if result.returncode != 1 or result.stdout or b"CellId import" not in result.stderr:
        raise SystemExit("unresolved or ambiguous identity import accepted")
PYTHON
  python3 -I - <<'PYTHON'
"""Run inside a fresh Linux network namespace with a preinstalled toolchain."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter

HERE = Path("benchmarks/admission").resolve()
MODULE = HERE.parents[1] / "crates/norn-kernel/src/commit_versions.rs"
SOURCES = [MODULE, HERE / "contract.rs"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def stage(root, lock):
    for source in SOURCES:
        dest = root / source.name
        shutil.copyfile(source, dest)
        if digest(dest) != lock[source.name]:
            raise ValueError(f"input changed: {source.name}")
    home = root / "home"
    home.mkdir()
    return {"PATH": "/usr/bin:/bin", "HOME": str(home), "LC_ALL": "C", "TMPDIR": str(root)}


def run(root, env, compiler, lock, mutant=False):
    for name, expected in lock.items():
        if digest(root / name) != expected:
            raise ValueError(f"unlocked input: {name}")
    if mutant:
        module = root / MODULE.name
        source = module.read_text()
        needle = "if current != expected"
        if source.count(needle) != 1:
            raise ValueError("CAS mutation site changed")
        module.write_text(source.replace(needle, "if current < expected"))
    subprocess.run([compiler, "--edition=2024", "contract.rs"], cwd=root, env=env, check=True)
    result = subprocess.run(["./contract"], cwd=root, env=env, capture_output=True, check=False)
    if mutant:
        if result.returncode != 101 or b"cas_safe expected=0 actual=1" not in result.stderr:
            raise ValueError("missing minimal CAS witness")
    else:
        result.check_returncode()
    return result.stdout


def main():
    start = perf_counter()
    if [name for _, name in socket.if_nameindex()] != ["lo"]:
        raise SystemExit("requires an isolated network namespace")
    compiler = subprocess.check_output(["rustup", "which", "rustc"], text=True).strip()
    version = subprocess.check_output([compiler, "-V"], text=True).strip()
    if not version.startswith("rustc 1.100.0 "):
        raise SystemExit("preload rustc 1.100.0")
    lock = {p.name: digest(p) for p in SOURCES}
    print(json.dumps(dict(compiler=version, inputs=lock, preload=perf_counter() - start)))
    outputs = []
    for trial in ["cold", "warm", "mutant", "missing"]:
        start = perf_counter()
        with TemporaryDirectory() as directory:
            root = Path(directory)
            env = stage(root, lock)
            ready = perf_counter()
            if trial == "missing":
                (root / MODULE.name).unlink()
                try:
                    run(root, env, compiler, lock)
                except FileNotFoundError as error:
                    if error.filename != str(root / MODULE.name):
                        raise
                else:
                    raise ValueError("accepted missing module")
            else:
                output = run(root, env, compiler, lock, trial == "mutant")
                if trial != "mutant":
                    outputs.append(output)
            print(json.dumps(dict(trial=trial, setup=ready-start, elapsed=perf_counter()-ready)))
    if not outputs[0] or outputs[0] != outputs[1]:
        raise ValueError("unstable contract result")
    print(outputs[0].decode().strip(), hashlib.sha256(outputs[0]).hexdigest())


if __name__ == "__main__":
    main()
PYTHON
  exit 0
fi
# Replay minimal failing and corrected inputs without building the workspace.
# The same gate binary checks both sides. A process error never counts as a catch.
replay_gate_failures() {
  python3 -I - "$1" "$upstream/replay" <<'PYTHON'
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

binary, root = sys.argv[1], Path(sys.argv[2])
root.mkdir()
subprocess.run(["git", "init", "-q", str(root)], check=True)
checker = Path("crates/norn-checker")
registry = checker / "conformance/diagnostic-codes"
for path in [registry, checker / "conformance/messages"]:
    shutil.copytree(path, root / path)
for path in [checker / "conformance/diagnostic-guidance.json",
             checker / "tests/non_code_literals.baseline.json",
             Path("tools/norn-ts/generated/diagnostics.json")]:
    (root / path).parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(path, root / path)
(root / "crates/norn-ui-checker/src").mkdir(parents=True)
consumer = root / "crates/norn-cell-do/tests"
consumer.mkdir(parents=True)
(consumer / "suites.rs").write_text('#[path = "source_freshness.rs"] mod source_freshness;')
(consumer / "source_freshness.rs").write_text('#[path = "../../norn-api/tests/support/rest.rs"] mod rest;')
support = root / "crates/norn-api/tests/support/rest.rs"
support.parent.mkdir(parents=True)
support.write_text('fn cell_scope() { crate::cell_fixture::physical_scope("org_demo", "dev"); }')
codes = ["core.composition." + name for name in (
    "invalid_contract", "missing_provider", "incompatible_binding", "review_binding", "ambiguous_provider")]
source = root / checker / "src/bindings.rs"
source.parent.mkdir()
source.write_text("fn emit() {\n" + "".join(f'emit_code("{code}");\n' for code in codes) + "}")
for code in codes:
    (root / registry / (code + ".json")).unlink()

manifest = root / checker / "Cargo.toml"
manifest.write_text('[package]\nname = "norn-checker"\n[dev-dependencies]\nserde = "1"\n'
                    '[target."cfg(unix)".dev-dependencies]\nnorn-checker = { path = "." }\n')
binary_src = root / checker / "src/bin"
binary_src.mkdir()
(binary_src / "restore.rs").write_text('use norn_checker::restore;')
(root / checker / "src/tests.rs").write_text('#![cfg(test)]\nuse serde::Serialize;')
placement = root / checker / "src/lib.rs"
placement.write_text('use serde::Serialize;')
dispatcher = root / "crates/norn-skeleton-guard/src/workspace.rs"
dispatcher.parent.mkdir(parents=True)
def write_dispatcher(lines):
    dispatcher.write_text("impl Workspace {\nfn check(&self) {\n" + "step();\n" * lines + "}\n}\n")

write_dispatcher(101)

def run(expected):
    result = subprocess.run([binary, "check", "--root", str(root), "--no-cargo", "--json",
                             "--only", "shared-fixture-root,diagnostic-registry,guard-function-length,dev-only-import"],
                            stdout=subprocess.PIPE, text=True, check=False)
    if result.returncode != expected:
        raise SystemExit(f"replay expected exit {expected}, got {result.returncode}: {result.stdout}")
    report = json.loads(result.stdout)
    checks = {check["name"]: check["violations"] for check in report["checks"]}
    rules = {"shared-fixture-root", "diagnostic-registry", "guard-function-length", "dev-only-import"}
    if set(checks) != rules or report["ok"] != (expected == 0):
        raise SystemExit(f"unexpected replay result: {report}")
    return checks

broken = run(1)
imports = broken["dev-only-import"]
if len(imports) != 1 or "src/lib.rs: production code imports test-only dependency serde" not in imports[0]["message"]:
    raise SystemExit("missed production use of a test dependency")
placement.write_text('#[cfg(test)] use serde::Serialize;')
if len(broken["guard-function-length"]) != 1:
    raise SystemExit("missed 101-line guard method")
write_dispatcher(100)
shared = broken["shared-fixture-root"]
if len(shared) != 1 or "crate::cell_fixture is absent" not in shared[0]["message"]:
    raise SystemExit(f"missed shared module regression: {shared}")
for code in codes:
    if not any(f"emitted diagnostic {code} is unregistered" in v["message"]
               for v in broken["diagnostic-registry"]):
        raise SystemExit(f"missed unregistered diagnostic {code}")
    path = registry / (code + ".json")
    shutil.copyfile(path, root / path)
support.write_text('fn physical_scope(_: &str, _: &str) {} fn cell_scope() { physical_scope("org_demo", "dev"); }')
# Cargo exposes the dependency alias, including target-specific declarations.
for declaration in ["dev-dependencies", "dependencies"]:
    manifest.write_text(f'[package]\nname = "norn-checker"\n[target."cfg(unix)".{declaration}]\n'
                        'wire-test = { package = "serde", version = "1" }\n')
    for edge in ["use wire_test as codec;", "pub use {wire_test::{self as codec, Serialize}};",
                 "extern crate wire_test as codec;"]:
        placement.write_text(edge)
        expected = int(declaration == "dev-dependencies")
        findings = run(expected)["dev-only-import"]
        if len(findings) != expected or any("dependency wire_test" not in v["message"] for v in findings):
            raise SystemExit(f"unexpected import result for {declaration} {edge}: {findings}")

# A detached test file must not count as executable law evidence.
package = consumer.parent
original_suite = (consumer / "suites.rs").read_bytes()
(package / "Cargo.toml").write_text('[package]\nname="norn-cell-do"\nautotests=false\n'
                                    '[[test]]\nname="suites"\npath="tests/suites.rs"\n')
(root / "LAWS.toml").write_text('[[law]]\nid="delivery"\nstatement="delivery is durable"\n'
    'production_symbol="deliver"\nmax_escapes=0\n'
    'enforced_by=[{path="crates/norn-cell-do/tests/delivery.rs",symbol="durable"}]\n')
(consumer / "delivery.rs").write_text('#[test] fn durable() {}')
def witness_result(expected):
    result = subprocess.run([binary, "check", "--root", str(root), "--no-cargo", "--json", "--only", "laws"],
                            capture_output=True, text=True)
    if result.returncode != expected or (expected and "missing from the test targets" not in result.stdout):
        raise SystemExit(f"unexpected witness registration result (expected {expected}): {result}")

for declaration, expected in [('mod delivery;', 0), ('#[path="delivery.rs"] mod renamed;', 0),
                              ('// mod delivery;', 1), ('#[cfg(any())] mod delivery;', 1),
                              ('mod delivery {}', 1), ('#[path="other.rs"] mod delivery;', 1)]:
    (consumer / "suites.rs").write_text(declaration)
    witness_result(expected)
(package / "src").mkdir()
(package / "src/suites.rs").write_text('#[path="../tests/delivery.rs"] mod delivery;')
for entry, expected in [('#[cfg(test)] mod suites;', 0), ('mod suites {}', 1)]:
    (package / "src/lib.rs").write_text(entry)
    witness_result(expected)
shutil.rmtree(package / "src")
with (package / "Cargo.toml").open("a") as targets:
    targets.write('[[test]]\nname="delivery"\n')
witness_result(0)
(consumer / "suites.rs").write_bytes(original_suite)
for temporary in [package / "Cargo.toml", root / "LAWS.toml", consumer / "delivery.rs"]:
    temporary.unlink()

# Let rustc resolve downstream visibility, including renamed public re-exports.
for visibility, expected in [("pub(crate)", 1), ("pub", 0)]:
    result = subprocess.run(["rustc", "--crate-type=lib", "--emit=metadata", "-Ddead_code", "--error-format=json",
                             "-o", str(root / "visibility.rmeta"), "-"],
                            input=f"mod inner {{ pub fn repair() {{}} }} {visibility} use inner::repair as fix;",
                            capture_output=True, text=True)
    codes = [json.loads(line).get("code") for line in result.stderr.splitlines()]
    dead = any(code and code["code"] == "dead_code" for code in codes)
    if result.returncode != expected or dead != bool(expected):
        raise SystemExit(f"unexpected visibility result for {visibility}: {result.stderr}")

if any(run(0).values()):
    raise SystemExit("corrected inputs were rejected")
seeded = root / "seeded/package.json"
seeded.parent.mkdir()
for manifest, expected in json.loads(Path("crates/norn-skeleton-guard/tests/fixtures/tsrs-only.json").read_text()):
    seeded.write_text(json.dumps(manifest))
    result = subprocess.run([binary, "check", "--root", str(root), "--no-cargo", "--json", "--only", "tsrs-only"],
                            stdout=subprocess.PIPE, text=True, check=False)
    found = [v["message"] for c in json.loads(result.stdout)["checks"] for v in c["violations"]
             if v["message"].startswith("seeded/")]
    if len(found) != expected:
        raise SystemExit(f"tsrs-only missed a seeded type checker: {found}")
seeded.unlink()
seeded.parent.rmdir()
subprocess.run(["git", "-C", str(root), "-c", "user.name=Replay", "-c",
                "user.email=replay@example.invalid", "commit", "-q", "--allow-empty", "-m", "base"],
               check=True)
for rule, body, expected in [
    ("similar-binding", "let score = scope;", 1),
    ("similar-binding", "let assessment = scope;", 0),
    ("assert-empty", 'assert!(closed_fact_records("[]").expect("empty list").is_empty());', 1),
    ("assert-empty", 'assert!(items.is_empty(),);', 1),
    ("assert-empty", 'assert!(!signed_ack.is_empty());', 1),
    ("assert-empty", 'assert!(!items.is_empty(), "details"); assert!(items.is_empty(), "details"); '
                     'assert!(!ready && items.is_empty()); assert_ne!(signed_ack, ""); '
                     'assert!(ready && items.is_empty()); assert_eq!(items, []); '
                     'debug_assert!(items.is_empty()); assert!(items.is_empty(1));', 0),
]:
    placement.write_text(f"fn evaluate(scope: u64) {{ {body} }}")
    # The outer CI base belongs to a different repository. Diff against the fixture's empty commit.
    report = json.loads(subprocess.check_output([binary, "lint", "--root", str(root), "--base", "HEAD", "--json"]))
    hits = [w for w in report["warnings"] if w["rule"] == rule]
    if len(hits) != expected or not report["ok"]:
        raise SystemExit(f"unexpected {rule} advisory for {body}: {report}")
for rule, expression, expected in [
    ("string-index-write", 'mixed["body"] = body', 1),
    ("string-index-write", 'outer["nested"][r"key"] = value', 1),
    ("string-index-write", '{ #[cfg(test)] mod cases { fn helper() { x["body"] = y; } } '
                           '#[test] fn probe() { x["body"] = y; } '
                           'values[0] = 1; map[key] = v; x.as_object_mut()?.insert("body".into(), body); '
                           'x["body"] == body }', 0),
    ("unchecked-count-sum", "descriptions.len() + matches.count()", 1),
    ("unchecked-count-sum", "matches.count() + descriptions.len()", 1),
    ("unchecked-count-sum", "descriptions.len().saturating_add(matches.count())", 0),
    ("unchecked-count-sum", "matches.count().checked_add(descriptions.len())", 0),
    ("discarded-error", "decode(input).map_err(|_| actor_corrupt(seq))", 1),
    ("discarded-error", "usize::try_from(PAGE).map_err(|_| FederationError::Placement)", 1),
    ("discarded-error", "decode(input).map_err(|_| { INVALID_UPLOAD })", 1),
    ("discarded-error", "decode(input).map_err(|_invalid| INVALID_UPLOAD)", 0),
    ("discarded-error", "decode(input).map_err(|error| corrupt(seq, error.line()))", 0),
]:
    placement.write_text(f"fn total() {{ let n = {expression}; }}")
    result = subprocess.run([binary, "lint", "--root", str(root), "--base", "HEAD", "--json"],
                            stdout=subprocess.PIPE, check=False)
    report = json.loads(result.stdout)
    hits = [v for v in report["violations"] if v["rule"] == rule]
    if result.returncode != expected or len(hits) != expected or report["ok"] != (expected == 0):
        raise SystemExit(f"unexpected {rule} lint for {expression}: {report}")
# Exercise comparisons against a committed contract, including nested commands.
contract = root / "crates/norn-cli/cli.contract.json"
contract.parent.mkdir(parents=True)
arg = dict(long="mode", short="m", aliases=["style"], positional=False, takes_value=True,
           multiple=True, required=False, default=["fast"], values=["fast", "safe"])
def snapshot(args):
    command = dict(args=args, subcommands={})
    contract.write_text(json.dumps(dict(format="norn-cli-contract/1", args={}, subcommands={"run": command})))

snapshot({"mode": arg})
docs = dispatcher.parents[1] / "md-doc-baseline.json"
docs.write_text(json.dumps(dict(editable={"README.md": 1024}, shrink_only={})))
readme = root / "README.md"
readme.write_text("[contract](crates/norn-cli/cli.contract.json)")
subprocess.run(["git", "-C", str(root), "add", str(contract), str(docs), str(readme)], check=True)
subprocess.run(["git", "-C", str(root), "-c", "user.name=Replay", "-c",
                "user.email=replay@example.invalid", "commit", "-qm", "contract"], check=True)

def check_rule(guard, rule, expected):
    result = subprocess.run([binary, "check", "--root", str(root), "--base", "HEAD",
                             "--no-cargo", "--json", "--only", guard], capture_output=True, text=True)
    if result.returncode != expected:
        raise SystemExit(f"{guard}: {result.stdout} {result.stderr}")
    rules = [v["rule"] for c in json.loads(result.stdout)["checks"] for v in c["violations"]]
    if rules != [rule] * expected:
        raise SystemExit(f"{guard}: unexpected findings {rules}")

for change, expected in [({"aliases": []}, 1), ({"required": True}, 1), ({"short": None}, 1),
                         ({"values": ["fast"]}, 1), ({"multiple": False}, 1),
                         ({"long": "kind", "aliases": ["style", "mode"]}, 0),
                         ({"values": ["fast", "safe", "new"]}, 0)]:
    snapshot({"mode": {**arg, **change}})
    check_rule("baseline-shrink-only", "cli-contract", expected)
for path, expected in [("gone.md", 1), ("crates/norn-cli/cli.contract.json#format", 0)]:
    readme.write_text(f"[contract]({path})")
    check_rule("markdown-budget", "documentation-path", expected)
# Exercise the built CLI and its actual inventory check. Only the external
# tools are simulated. Successful empty runs must never count as evidence.
tools = root / "tools"
tools.mkdir(exist_ok=True)
env = dict(os.environ, PATH=f"{tools.resolve()}:{os.environ['PATH']}")
def replay(command, tool, body, expected, marker):
    stub = tools / tool
    stub.write_text("#!/bin/sh\n" + body + "\n")
    stub.chmod(0o700)
    args = [command] if isinstance(command, str) else command
    result = subprocess.run([binary, *args], env=env, text=True, capture_output=True)
    if result.returncode != expected or marker not in result.stderr + result.stdout:
        raise SystemExit(f"{command} replay failed: {result}")

version = 'if [ "$1" = --version ]; then echo "Version: 0.2026.11.22.1ce6a59"; exit 0; fi\n'
ok = 'echo "verification results:: 1 verified, 0 errors"'
calls = root / "verus-calls"
counted = f'echo run >> "{calls}"\n'
def prove(*flags):
    return ["prove", "--verus", "--cache-dir", str(root / "proof-cache"), *flags]
def runs():
    return calls.read_text().count("run") if calls.exists() else 0
replay(prove(), "verus", version + counted + ok, 0, "Implementation contract")
cold = runs()
replay(prove(), "verus", version + counted + ok, 0, " cached, 0 proved, 0 failed")
if cold == 0 or runs() != cold:
    raise SystemExit("an unchanged proof stage ran Verus again")
replay(prove("--cold"), "verus", version + counted + ok, 0, "Implementation contract")
if runs() != 2 * cold:
    raise SystemExit("--cold reused cached verdicts")
for bad in ["exit 0", ok.replace("1 verified", "0 verified"), ok + "\n" + ok]:
    for _ in range(2):
        replay(prove(), "verus", version + bad, 2, "missing or ambiguous proof results")
replay(prove(), "verus", version + ok + "\nexit 1", 2, "verus failed")
print("norn-gate replay passed, including visibility, imports, CLI and documentation controls")
PYTHON
}

if [[ ${1:-} == --replay ]]; then
  if [[ ! -x $norn_guard ]]; then norn_guard=norn-gate; fi
  replay_gate_failures "${NORN_GATE_BIN:-$norn_guard}"
  exit 0
fi
if [[ ${CI:-} == true || ${GITHUB_ACTIONS:-} == true ]]; then
  : "${NORN_CI_BASE:?guards: NORN_CI_BASE must be set in CI}"
fi
base_ref="${NORN_CI_BASE:-origin/main}"
base_sha="$(git rev-parse --verify "${base_ref}^{commit}")" || {
  printf 'guards: cannot resolve comparison base %s\n' "$base_ref" >&2
  exit 1
}
head_sha="$(git rev-parse --verify "HEAD^{commit}")"
if [[ $base_sha == "$head_sha" ]]; then
  printf 'guards: comparison base %s resolves to HEAD (%s); refusing self-comparison\n' "$base_ref" "$head_sha" >&2
  exit 1
fi
scope=${NORN_CI_SCOPE:-full}

prepare_guard() {
  # A matching cache key binds the executable to the guard sources and toolchain.
  # A prefix restore only warms dependencies and must rebuild the check.
  if [[ ${NORN_GATE_PREBUILT:-false} == true && -x $norn_guard ]]; then
    :
  elif [[ ${NORN_GUARD_CACHE_HIT:-false} != true || ! -x $norn_guard ]]; then
    cargo build --locked --release "${guard[@]}" "${guard_target[@]}" --bin norn-gate
  fi
  replay_gate_failures "$norn_guard"
}

locked_fetch() {
  cargo fetch --locked
}

source_reports() {
  "$norn_guard" zen-dependency-tree --root "$PWD"
  "$norn_guard" moon-crates --root "$PWD" --check
  "$norn_guard" size-budget --root "$PWD"
  "$norn_guard" report --root "$PWD" --tests
}

public_api_boundary() {
  public_api_changes=
  if [[ $scope == affected ]]; then
    public_api_changes=$(git diff --name-only --no-renames "$base_sha...HEAD" -- \
      crates/norn-expr/ vendor/zen/ Cargo.lock Cargo.toml \
      crates/norn-skeleton-guard/src/ci/public_api_boundary.rs)
  fi
  if [[ $scope != affected || -n $public_api_changes ]]; then
    if ! command -v cargo-public-api >/dev/null 2>&1; then
      bash scripts/ci/install-public-api.sh "$upstream/bin"
      export PATH="$upstream/bin:$PATH"
    fi
    ensure_tool cargo-public-api 0.52.0 cargo-public-api
    rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
    "$norn_guard" public-api-boundary --root "$PWD" --toolchain nightly-2026-08-18
  else
    echo "Public API boundary inputs are unchanged"
  fi
}

dependency_policy() {
  ensure_tool cargo-deny 0.22.2 cargo-deny
  cargo deny --locked check
  cargo deny --locked --config "$PWD/deny.toml" "${guard[@]}" check
}

workspace_checks() {
  run_parallel source_reports dependency_policy
  "$norn_guard" check --root "$PWD" --base "$base_sha"
}

guard_tests() {
  if [[ $scope == affected ]]; then
    merge_base=$(git merge-base "$base_sha" "$head_sha")
    guard_changes=$(git diff --name-only --no-renames "$merge_base" "$head_sha" -- \
      crates/norn-skeleton-guard/src/ \
      crates/norn-skeleton-guard/tests/ \
      crates/norn-skeleton-guard/Cargo.toml \
      crates/norn-skeleton-guard/Cargo.lock)
    if [[ -z $guard_changes ]]; then
      return 0
    fi
  fi
  cargo test --locked --no-fail-fast "${guard[@]}" "${guard_target[@]}" -- --skip workspace_guards
}

# Run each function in its own errexit shell and reap all siblings even
# after a failure. Only the join handles nonzero statuses.
run_parallel() {
  local branch pid status=0
  local -a pids=()
  for branch in "$@"; do
    "$branch" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || status=$?
  done
  return "$status"
}

# Keep Cargo metadata and the public API build behind the locked fetch.
# A policy failure must not suppress the API or guard test results.
run_parallel prepare_guard locked_fetch
run_parallel public_api_boundary workspace_checks guard_tests
