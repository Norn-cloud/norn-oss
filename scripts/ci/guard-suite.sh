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
# Replay minimal failing and corrected inputs without building the workspace.
# The same gate binary checks both sides. A process error never counts as a catch.
replay_gate_failures() {
  python3 -I - "$1" "$upstream/replay" <<'PYTHON'
import json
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
if any(run(0).values()):
    raise SystemExit("corrected inputs were rejected")
subprocess.run(["git", "-C", str(root), "-c", "user.name=Replay", "-c",
                "user.email=replay@example.invalid", "commit", "-q", "--allow-empty", "-m", "base"],
               check=True)
for local, expected in [("score", 1), ("assessment", 0)]:
    placement.write_text(f"fn evaluate(scope: u64) {{ let {local} = scope; }}")
    # The outer CI base belongs to a different repository. Diff against the fixture's empty commit.
    report = json.loads(subprocess.check_output([binary, "lint", "--root", str(root), "--base", "HEAD", "--json"]))
    hits = [w for w in report["warnings"] if w["rule"] == "similar-binding"]
    if len(hits) != expected or not report["ok"]:
        raise SystemExit(f"unexpected binding advisory for {local}: {report}")
for rule, expression, expected in [
    ("unchecked-count-sum", "descriptions.len() + matches.count()", 1),
    ("unchecked-count-sum", "matches.count() + descriptions.len()", 1),
    ("unchecked-count-sum", "descriptions.len().saturating_add(matches.count())", 0),
    ("unchecked-count-sum", "matches.count().checked_add(descriptions.len())", 0),
    ("discarded-error", "decode(input).map_err(|_| actor_corrupt(seq))", 1),
    ("discarded-error", "decode(input).map_err(|error| corrupt(seq, error.line()))", 0),
]:
    placement.write_text(f"fn total() {{ let n = {expression}; }}")
    result = subprocess.run([binary, "lint", "--root", str(root), "--base", "HEAD", "--json"],
                            stdout=subprocess.PIPE, check=False)
    report = json.loads(result.stdout)
    hits = [v for v in report["violations"] if v["rule"] == rule]
    if result.returncode != expected or len(hits) != expected or report["ok"] != (expected == 0):
        raise SystemExit(f"unexpected {rule} lint for {expression}: {report}")
print("norn-gate replay passed for six failure classes, binding advisory and corrected controls")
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
  if [[ ${NORN_GUARD_CACHE_HIT:-false} != true || ! -x $norn_guard ]]; then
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
  "$norn_guard" report --root "$PWD" --base "$base_sha" --tests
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
