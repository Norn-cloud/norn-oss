import hashlib
import json
import re
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SHARED_ADMISSION_FILES = (
    "crates/norn-skeleton-guard/src/ci/cache.rs",
    "crates/norn-skeleton-guard/src/ci/stat_memo.rs",
    "crates/norn-skeleton-guard/src/proofs.rs",
    "crates/norn-skeleton-guard/src/proofs/tools.rs",
    "crates/norn-skeleton-guard/src/proofs/units.rs",
)
VERUS_ADMISSION_FILES = (
    "crates/norn-skeleton-guard/src/ci/modules.rs",
    "crates/norn-skeleton-guard/src/laws.rs",
    "crates/norn-skeleton-guard/src/laws/features.rs",
    "crates/norn-skeleton-guard/src/production_ast.rs",
    "crates/norn-skeleton-guard/src/proofs/contracts.rs",
    "crates/norn-skeleton-guard/src/proofs/obligations.rs",
    "crates/norn-skeleton-guard/src/proofs/results.rs",
    "crates/norn-skeleton-guard/src/proofs/surface.rs",
)
SPOCK_ADMISSION_FILES = (
    "crates/norn-skeleton-guard/spock-obligations.json",
    "crates/norn-skeleton-guard/src/proofs/spock_obligations.rs",
)
ADMISSION_FILES = {
    "spock": tuple(sorted((*SHARED_ADMISSION_FILES, *SPOCK_ADMISSION_FILES))),
    "verus": tuple(sorted((*SHARED_ADMISSION_FILES, *VERUS_ADMISSION_FILES))),
}


def _sha256(value):
    return hashlib.sha256(value).hexdigest()


def canonical_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def admission_digest(backend):
    files = ADMISSION_FILES.get(backend)
    if files is None:
        raise ValueError(f"unknown proof backend {backend}")
    digest = hashlib.sha256()
    for path in files:
        digest.update(path.encode("utf-8"))
        digest.update(b"\0")
        try:
            with (ROOT / path).open("rb") as source:
                digest.update(hashlib.sha256(source.read()).digest())
        except OSError as error:
            raise ValueError(f"missing admission input {path}: {error}") from error
    return digest.hexdigest()


def key_for(material_schema, unit_id, check, tool_fingerprint, inputs):
    material = {
        "schema": material_schema,
        "id": unit_id,
        "check": check,
        "tool": tool_fingerprint,
        "inputs": inputs,
    }
    return _sha256(canonical_json(material).encode())


def validate(replay, scopes, backend):
    if not isinstance(replay, dict) or not isinstance(scopes, dict):
        raise ValueError("missing proof replay or scopes")
    expected_kinds = {"verus": {"verus"}, "spock": {"spock-traces", "spock-prove", "spock-script"}}
    if backend not in expected_kinds:
        raise ValueError(f"unknown proof backend {backend}")
    expected_admission = admission_digest(backend)
    schema = replay.get("material_schema")
    if type(schema) is not int or schema != 1:
        raise ValueError("unknown proof material schema")
    fingerprints = replay.get("tool_fingerprints")
    if not isinstance(fingerprints, dict) or set(fingerprints) != {backend}:
        raise ValueError(f"missing or unexpected {backend} tool fingerprint")
    tool = fingerprints[backend]
    if not isinstance(tool, str) or re.fullmatch(r"[0-9a-f]{64}", tool) is None:
        raise ValueError(f"invalid {backend} tool fingerprint")
    units = replay.get("units")
    order = replay.get("unit_order")
    if not isinstance(units, list) or not isinstance(order, list) or len(order) != len(units):
        raise ValueError("missing proof unit order")
    by_id = {}
    for unit in units:
        if not isinstance(unit, dict) or not isinstance(unit.get("id"), str) or unit["id"] in by_id:
            raise ValueError("duplicate or malformed proof unit")
        by_id[unit["id"]] = unit
    if any(not isinstance(unit_id, str) for unit_id in order) or set(order) != set(by_id):
        raise ValueError("proof unit order differs from replay units")
    aggregate = hashlib.sha256()
    for unit_id in order:
        unit = by_id[unit_id]
        scope = scopes.get(unit_id)
        if not isinstance(scope, dict):
            raise ValueError(f"missing scope for {unit_id}")
        check = scope.get("check")
        if not isinstance(check, dict):
            raise ValueError(f"missing check for {unit_id}")
        kind = check.get("kind")
        if kind not in expected_kinds[backend]:
            raise ValueError(f"{unit_id} is not a {backend} proof unit")
        admission = check.get("admission_sha256")
        if (not isinstance(admission, str)
                or re.fullmatch(r"[0-9a-f]{64}", admission) is None
                or admission != expected_admission):
            raise ValueError(f"{unit_id}: obsolete or missing {backend} proof admission")
        if not isinstance(unit.get("key"), str) or re.fullmatch(r"[0-9a-f]{64}", unit["key"]) is None:
            raise ValueError(f"invalid proof key for {unit_id}")
        paths = scope.get("inputs")
        if (not isinstance(paths, list) or not paths
                or any(not isinstance(path, str) or Path(path).is_absolute() or ".." in Path(path).parts for path in paths)
                or len(paths) != len(set(paths))):
            raise ValueError(f"invalid proof inputs for {unit_id}")
        input_digests = {}
        for path in paths:
            norm = path.replace("\\", "/")
            if norm in input_digests:
                raise ValueError(f"duplicate normalized proof input {norm} for {unit_id}")
            try:
                with (ROOT / path).open("rb") as source:
                    input_digests[norm] = _sha256(source.read())
            except OSError as error:
                raise ValueError(f"missing proof input {path}: {error}") from error
        expected_key = key_for(schema, unit_id, check, tool, input_digests)
        if unit["key"] != expected_key:
            raise ValueError(f"proof key does not bind current inputs for {unit_id}")
        aggregate.update(unit["key"].encode("ascii"))
    if replay.get("key") != aggregate.hexdigest():
        raise ValueError(f"{backend} aggregate key does not bind unit order")
