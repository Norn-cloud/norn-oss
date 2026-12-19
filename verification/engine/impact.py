import re
import subprocess
import tomllib

from controls import POLICY, ROOT


SPEC = "verification/engine/contracts.toml"
LINKS = "verification/engine/interfaces.toml"
REVIEW = "verification/engine/PROMISES.md"


def normalized(value):
    if isinstance(value, dict):
        return {key: normalized(item) for key, item in value.items()}
    if isinstance(value, list):
        if len(set(value)) != len(value):
            raise ValueError("duplicate contract member")
        return sorted(value)
    return value


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True)


def previous(base, name):
    if not git("ls-tree", "--name-only", base, "--", name).strip():
        return None
    return normalized(tomllib.loads(git("show", f"{base}:{name}")))


def owner(owners, path):
    candidates = (key for key in owners if path == key or path.startswith(key + "/"))
    return owners.get(max(candidates, key=len, default=None))


def proof_owners(interfaces, domains):
    for name, files in interfaces.get("proof_inputs", {}).items():
        if not files or name not in domains and name not in interfaces["links"]:
            raise ValueError(f"invalid proof owner {name}")
        for path in files:
            if (not path.startswith(("verification/assurance/", "verification/engine/"))
                    or (ROOT / path).resolve() != ROOT / path or not (ROOT / path).is_file()
                    or any(p in {"", ".", ".."} for p in path.split("/")) or "\\" in path or ":" in path):
                raise ValueError(f"invalid proof input {path}")
            yield name, path


def _lean_contract(source):
    if "\r" in source or any(
            line.lstrip().startswith("--") or "/-" in line or "-/" in line
            or line.lstrip().startswith(("macro ", "macro_rules ", "syntax ", "elab "))
            for line in source.splitlines()):
        return None
    trailing_newline = source.endswith("\n")
    lines = source.split("\n")
    if trailing_newline:
        lines.pop()
    result = []
    index = 0
    proof_count = 0
    while index < len(lines):
        line = lines[index]
        if not line.startswith("theorem "):
            result.append(line)
            index += 1
            continue
        signature_end = None
        cursor = index
        while cursor < len(lines):
            line = lines[cursor]
            if line.rstrip().endswith(":= by"):
                signature_end = cursor
                break
            next_line = cursor + 1
            if next_line >= len(lines) or not lines[next_line].startswith(" "):
                break
            cursor = next_line
        if signature_end is None:
            result.append(lines[index])
            index += 1
            continue
        result.extend(lines[index:signature_end + 1])
        index = signature_end + 1
        body_lines = 0
        while index < len(lines):
            line = lines[index]
            if not line:
                index += 1
                continue
            if line.startswith("  "):
                body_lines += 1
                index += 1
                continue
            if line.startswith((" ", "\t")):
                return None
            break
        if body_lines == 0:
            return None
        result.append("  <proof-body>")
        proof_count += 1
    if not proof_count:
        return None
    normalized = "\n".join(result)
    return normalized + ("\n" if trailing_newline else "")


def private_lean_change(before, after):
    if before is None or after is None or before == after:
        return False
    old, new = _lean_contract(before), _lean_contract(after)
    return old is not None and new is not None and old == new


def check_impact(network, contracts, interfaces, base):
    plan = network.get("impact")
    if not re.fullmatch("[0-9a-f]{40,64}", base) or not plan or plan.get("base") != base:
        raise ValueError("missing or stale domain impact analysis")
    domains, links, features = network["domains"], network["links"], network["feature_links"]
    for field, universe in (("reprove_domains", domains), ("recheck_links", links),
                            ("refresh_feature_evidence", features), ("recompose_features", features)):
        values = plan[field]
        if values != sorted(set(values)) or not set(values) <= universe.keys():
            raise ValueError(f"unknown or duplicate member of {field}")
    old = previous(base, SPEC)
    old_interfaces = previous(base, LINKS)
    touched = set(git("diff", "--name-only", "--no-renames", "-z", base, "HEAD", "--").split("\0")) - {""}
    owners = interfaces["owners"]
    local = set()
    outside = set()
    for path in touched - {SPEC, LINKS, REVIEW}:
        impacted = {key for key, domain in domains.items() if path in domain["inputs"]}
        if primary := owner(owners, path):
            impacted.add(primary)
        local.update(impacted)
        if not impacted or path == str(POLICY.relative_to(ROOT)):
            outside.add(path)
    if plan["outside_ownership"] != sorted(outside):
        raise ValueError("unaccounted input outside domain ownership")
    full = bool(REVIEW in touched or outside or old is None or old_interfaces is None or any(
        old.get(k, {}) != contracts.get(k, {}) for k in ("profiles", "observers", "mediation")))
    if plan["full_review"] is not full:
        raise ValueError("wrong full-review decision")
    if full:
        expected = set(domains), set(links), set(features)
    else:
        expected = incremental(plan, old, old_interfaces, contracts, interfaces, local, features, touched)
    if refresh_features(contracts, expected[0], expected[2]) != set(plan["refresh_feature_evidence"]):
        raise ValueError("stale or unrelated feature evidence")
    if expected != (set(plan["reprove_domains"]), set(plan["recheck_links"]), set(plan["recompose_features"])):
        raise ValueError("impact misses a dependency or crosses an unrelated boundary")


def refresh_features(contracts, local, changed):
    return changed | {name for name, feature in contracts["features"].items()
                      if local & feature_domains(feature, contracts["layers"])}


def feature_domains(feature, layers):
    closure = set(feature["layers"]) | {"evolution"}
    pending = list(closure)
    while pending:
        extra = set(layers[pending.pop()]["requires"]) - closure
        closure.update(extra)
        pending.extend(extra)
    return closure


def lean_pair(base, path):
    previous_source = None
    if git("ls-tree", "--name-only", base, "--", path).strip():
        previous_source = subprocess.check_output(["git", "show", f"{base}:{path}"], cwd=ROOT).decode()
    source = ROOT / path
    current_source = source.read_bytes().decode() if source.is_file() and not source.is_symlink() else None
    return previous_source, current_source


def incremental(plan, old, before, contracts, current, local, features, touched, read_pair=lean_pair):
    edges, changed, boundaries = set(), set(), set()
    previous_inputs = before.get("proof_inputs", {})
    for name, paths in previous_inputs.items():
        if not set(paths) <= set(current.get("proof_inputs", {}).get(name, [])):
            raise ValueError(f"removed proof binding for {name}")
    for name, path in proof_owners(current, contracts["layers"]):
        if path in touched or path not in previous_inputs.get(name, []):
            local.update(name.split("->"))
            if name in current["links"]:
                edges.add(name)
    old_owners, owners = before["owners"], current["owners"]
    moved = {prefix for prefix in old_owners.keys() | owners.keys()
             if old_owners.get(prefix) != owners.get(prefix)}
    paths = set(plan["boundary_changes"])
    if not moved <= paths <= touched | moved:
        raise ValueError("invalid paths in boundary changes")
    proof_bindings = before.get("proof_inputs", {})
    lean_boundaries = set()
    lean_private = set()
    for path in touched:
        if not path.endswith(".lean"):
            continue
        bound_owners = {name for name, files in proof_bindings.items() if path in files}
        bound_owners.update(name for name, files in current.get("proof_inputs", {}).items() if path in files)
        if not bound_owners:
            continue
        binding_changed = any(proof_bindings.get(name) != current.get("proof_inputs", {}).get(name)
                             for name in bound_owners)
        private = not binding_changed and private_lean_change(*read_pair(plan["base"], path))
        if private:
            lean_private.add(path)
        else:
            lean_boundaries.add(path)
            for name in bound_owners:
                if name in current["links"] or name in before["links"]:
                    boundaries.update(filter(None, name.split("->")))
                else:
                    boundaries.add(name)
    if not lean_boundaries <= paths or lean_private & paths:
        raise ValueError("Lean proof boundary classification differs from the impact plan")
    for path in paths:
        boundaries.update(filter(None, (owner(owners, path), owner(old_owners, path))))
    local.update(boundaries)
    public = set()
    for name, layer in contracts["layers"].items():
        prior = old["layers"].get(name, {})
        if any(layer[k] != prior.get(k) for k in ("requires", "laws")):
            public.add(name)
        if name in public or any(layer[k] != prior.get(k) for k in ("units", "sources")):
            local.add(name)
    for name, terms in current["links"].items():
        ends = set(name.split("->"))
        if ends & boundaries or before["links"].get(name) != terms:
            local.update(ends)
            edges.add(name)
        if ends & public:
            edges.add(name)
    for name, feature in contracts["features"].items():
        closure = feature_domains(feature, contracts["layers"])
        if old["features"].get(name) != feature or edges.intersection(features[name]) or public & closure:
            changed.add(name)
    return local, edges, changed
