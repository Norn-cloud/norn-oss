import hashlib
import json
import re
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]


def _sha256(value):
    return hashlib.sha256(value).hexdigest()


def canonical_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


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
    expected_kinds = {"verus": {"verus"}, "spock": {"spock-traces", "spock-prove", "spock-script"}}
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
        kind = scope.get("check", {}).get("kind")
        if kind not in expected_kinds.get(backend, set()):
            raise ValueError(f"{unit_id} is not a {backend} proof unit")
        if not isinstance(unit.get("key"), str) or re.fullmatch(r"[0-9a-f]{64}", unit["key"]) is None:
            raise ValueError(f"invalid proof key for {unit_id}")
        paths = scope.get("inputs")
        if (not isinstance(paths, list) or not paths
                or any(not isinstance(path, str) or Path(path).is_absolute() or ".." in Path(path).parts for path in paths)
                or len(paths) != len(set(paths))):
            raise ValueError(f"invalid proof inputs for {unit_id}")
        input_digests = {}
        for path in paths:
            try:
                with (ROOT / path).open("rb") as source:
                    input_digests[path.replace("\\", "/")] = _sha256(source.read())
            except OSError as error:
                raise ValueError(f"missing proof input {path}: {error}") from error
        expected_key = key_for(schema, unit_id, scope.get("check"), tool, input_digests)
        if unit["key"] != expected_key:
            raise ValueError(f"proof key does not bind current inputs for {unit_id}")
        aggregate.update(unit["key"].encode("ascii"))
    if replay.get("key") != aggregate.hexdigest():
        raise ValueError(f"{backend} aggregate key does not bind unit order")
