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
RUNTIME_MANIFEST = ROOT / "verification/engine/runtime-faults.json"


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


def _load_runtime_manifest():
    raw = json.loads(RUNTIME_MANIFEST.read_text(encoding="utf-8"))
    if raw.get("schema") != 1:
        raise ValueError(f"unsupported runtime fault manifest schema: {raw.get('schema')}")
    return raw["groups"]


RUNTIME_GROUPS = _load_runtime_manifest()


def _edits(fault):
    return tuple((edit["path"], edit["before"], edit["after"]) for edit in fault["edits"])


def _suites(group):
    return {name: (tuple(suite["cargo"]), suite["tests"], suite["source"])
            for name, suite in RUNTIME_GROUPS[group]["suites"].items()}


def _faults(group):
    return {name: (fault["suite"], fault["test"], fault["failure"], _edits(fault))
            for name, fault in RUNTIME_GROUPS[group]["faults"].items()}


def _probes(group):
    return {name: (probe["code"], *((probe[use]["path"], probe[use]["text"])
                                    for use in ("refused", "accepted") if use in probe))
            for name, probe in RUNTIME_GROUPS[group]["probes"].items()}


def _examples(group, path):
    listed = RUNTIME_GROUPS[group]["examples"]
    found = re.findall(r"```compile_fail,(E\d+)\n(.*?)\n```", (ROOT / path).read_text(), re.S)
    matches = {name: [block for block in found if block[1].count(example["contains"]) == 1] for name, example in listed.items()}
    for name, example in listed.items():
        if example["path"] != path or [code for code, _ in matches[name]] != [example["code"]]:
            raise ValueError(f"{name}: expected one {example['code']} example in {path}")
    examples = {name: block for name, (block,) in matches.items()}
    if sorted(examples.values()) != sorted(found):
        raise ValueError(f"{path}: unlisted or repeated compile_fail example")
    return examples


SUITES = _suites("runtime")
ENGINE_RUNTIME = _faults("runtime")
REPEAT_COMPILE_FAIL = _probes("runtime")
EVOLUTION_ENGINE_SUITES = _suites("evolution_engine_runtime")
EVOLUTION_ENGINE_RUNTIME = _faults("evolution_engine_runtime")
EVOLUTION_CLI_SUITES = _suites("evolution_cli_runtime")
EVOLUTION_CLI_RUNTIME = _faults("evolution_cli_runtime")
EVOLUTION_CLI_COMPILE_FAIL = _probes("evolution_cli_runtime")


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


MATCH_CRATE = "crates/norn-match"
MATCH_ROOT = ROOT / MATCH_CRATE


def match_material():
    source = MATCH_ROOT / "src"
    inputs = {path.name: sha(path.read_bytes()) for path in sorted(source.glob("*.rs"))}
    inputs["tests/soundness.rs"] = sha((MATCH_ROOT / "tests/soundness.rs").read_bytes())
    mutants, rejected = {}, {}
    for name, fault in RUNTIME_GROUPS["match_runtime"]["faults"].items():
        edit, = fault["edits"]
        path, test, reason = ROOT / edit["path"], fault["test"], fault["failure"]
        if edit["path"] != f"{MATCH_CRATE}/src/{path.name}":
            raise ValueError(f"{name}: {path} is outside {source}")
        changed, _ = mutate_body(path.read_text(), edit["function"], edit["before"], edit["after"])
        mutants[name] = (path.name, changed, test, reason)
        rejected[name] = {"mutant_sha256": sha(changed.encode()), "test": test, "failure": reason}
    _, example = _examples("match_runtime", f"{MATCH_CRATE}/src/compile.rs")["forge-root"]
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


KERNEL_LIMITS = "crates/norn-kernel/src/limits.rs"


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
    for name, (code, example) in _examples("evolution_engine_runtime", KERNEL_LIMITS).items():
        rejected[name] = {
            "mutant_sha256": sha(example.encode()),
            "failure": code,
        }
    return {"inputs_sha256": {path: sha((ROOT / path).read_bytes()) for path in sorted(paths)},
            "rejected_mutants": rejected}, mutants


def evolution_cli_runtime_material():
    paths, mutants, rejected = _evolution_suite_material(EVOLUTION_CLI_SUITES, EVOLUTION_CLI_RUNTIME)
    for name, (code, (path, snippet)) in EVOLUTION_CLI_COMPILE_FAIL.items():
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
    compile_fail_examples = _examples("evolution_engine_runtime", KERNEL_LIMITS)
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
        for name, (code, example) in compile_fail_examples.items():
            probe = subprocess.run(
                ["rustc", "--edition=2024", "--crate-type=lib", "--emit=metadata",
                 *kernel_search, "--extern", f"norn_kernel={kernel_lib}", "-"],
                input=example, cwd=work, env=run_env, text=True, capture_output=True, timeout=120,
            )
            if probe.returncode != 1 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
                raise ValueError(f"{name}: expected only {code}\n{probe.stderr}")
            print(f"rejected {name} with {code}", file=sys.stderr)

    return _run_evolution_clean_and_mutants(
        work, build_env, run_env, mutant_env, EVOLUTION_ENGINE_SUITES, EVOLUTION_ENGINE_RUNTIME, material, mutants,
        run_kernel_compile_fail, profile=EVOLUTION_ENGINE_PROFILE,
    )


def check_evolution_cli_runtime(work, files):
    material, mutants = evolution_cli_runtime_material()
    checkout(work, files, material["inputs_sha256"])
    build_env, run_env, mutant_env = _prepare_cargo_envs(enable_mbx=True)

    def run_cli_compile_fail():
        for name, (code, (path, snippet)) in EVOLUTION_CLI_COMPILE_FAIL.items():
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
TEST = "suites::quantity_reservations::checked_batch_"
FORMAL = {
    name: (symbol, fault[0], fault[1])
    for symbol, (_, faults) in LOCAL_COMPOSITIONS["checked_batch"].queries.items()
    for name, fault in faults.items()
}
CHECKED = CELL + "store/checked.rs"
GLUE = {"submission", "receipt", "internal", "operations", "snapshot"}
RUNTIME = {name: (fault["failure"], _edits(fault))
           for name, fault in RUNTIME_GROUPS["batch_runtime"]["faults"].items()}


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
    examples = _examples("batch_runtime", CHECKED)
    if set(mutations) != set(FORMAL) | GLUE:
        raise ValueError("incomplete batch controls")
    for name, (code, example) in examples.items():
        rejected[name] = {"mutant_sha256": sha(example.encode()), "failure": code}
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
    for name, (code, example) in examples.items():
        probe = subprocess.run(["rustc", "--edition=2024", "--crate-type=lib", "--emit=metadata",
                                *search, "--extern", f"norn_cell={library}", "-"],
                               input=example, cwd=work, env=run_env, text=True, capture_output=True, timeout=120)
        if probe.returncode != 1 or re.findall(r"^error\[(E\d+)\]", probe.stderr, re.M) != [code]:
            raise ValueError(f"{name}: expected only {code}\n{probe.stderr}")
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
