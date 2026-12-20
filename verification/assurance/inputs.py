import hashlib
import json
from pathlib import Path
import re
import sys

import treasury


def name(value):
    if not isinstance(value, str) or not re.fullmatch(r"[a-zA-Z0-9._-]+", value):
        raise ValueError("invalid graph identifier")
    return json.dumps(value)


def listing(items):
    return "[" + ", ".join(items) + "]"


def extract(source):
    artifacts = json.loads(source)
    (entity,) = (a for a in artifacts if a["artifactId"] == "treasury.CashShift.entity")
    if entity["kind"] != "entity" or entity["payload"]["entityVersion"] != "2.0":
        raise ValueError("expected treasury entity v2")
    obj = entity["payload"]["objectType"]
    (lifecycle,) = (item for item in obj["lifecycles"] if item["property"] == "status")
    (field,) = (item for item in obj["properties"] if item["id"] == "status")
    states = {item["value"] for item in field["type"]["values"]}
    actions = {a["artifactId"] for a in artifacts if a["kind"] == "action"}
    edges = []
    for edge in lifecycle["transitions"]:
        if f'treasury.{edge["id"]}.action' not in actions:
            raise ValueError("missing action declaration")
        for start in edge["from"]:
            if start not in states or edge["to"] not in states:
                raise ValueError("undeclared state")
            edges.append(f'({name(start)}, {name(edge["id"])}, {name(edge["to"])})')
    return "\n".join([
        "namespace Treasury",
        f'def initial : List String := {listing(map(name, lifecycle["initial"]))}',
        f'def terminal : List String := {listing(map(name, lifecycle["terminal"]))}',
        f'def edges : List (String × String × String) := {listing(edges)}',
        "end Treasury",
        treasury.extract(source),
    ])


if __name__ == "__main__":
    fixture = Path("../../crates/norn-checker/tests/fixtures/v2/treasury.json").read_bytes()
    target = Path(sys.argv[1])
    target.joinpath("Inputs.lean").write_text(extract(fixture))
    target.joinpath("treasury-controls.json").write_text(json.dumps(treasury.controls(fixture), sort_keys=True))
    target.joinpath("input.sha256").write_text(hashlib.sha256(fixture).hexdigest())
