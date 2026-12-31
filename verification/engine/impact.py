import json
import re
import subprocess
import tomllib

from controls import POLICY, ROOT


SPEC = "verification/engine/contracts.toml"
LINKS = "verification/engine/interfaces.toml"
REVIEW = "verification/engine/PROMISES.md"
OBLIGATIONS = "crates/norn-skeleton-guard/verus-obligations.json"
SPOCK_OBLIGATIONS = "crates/norn-skeleton-guard/spock-obligations.json"
RETIRED_DUPLICATE_VERUS_MODULES = {
    "crates/norn-expr/src/fuel_core.rs": "crates/norn-core/src/fuel_core.rs",
}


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


def previous_json(base, name):
    if not git("ls-tree", "--name-only", base, "--", name).strip():
        return None
    return parse_obligations(git("show", f"{base}:{name}"))


def previous_spock_obligations(base, name):
    if not git("ls-tree", "--name-only", base, "--", name).strip():
        return None
    return parse_spock_obligations(git("show", f"{base}:{name}"))


def parse_spock_obligations(source):
    def unique_pairs(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"duplicate Spock obligation key {key}")
            result[key] = value
        return result
    parsed = json.loads(source, object_pairs_hook=unique_pairs)
    if not isinstance(parsed, dict) or not parsed:
        raise ValueError("empty or malformed Spock obligation registry")
    for unit_id, entry in parsed.items():
        if (not isinstance(unit_id, str) or not unit_id.startswith("spock:prove:")
                or unit_id.strip() != unit_id or not isinstance(entry, dict)
                or set(entry) != {"model", "obligation_statements", "specification_sha256"}):
            raise ValueError(f"malformed Spock obligation entry {unit_id}")
        model = entry["model"]
        statements = entry["obligation_statements"]
        spec_sha = entry["specification_sha256"]
        if (not isinstance(model, str) or re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", model, re.ASCII) is None
                or not isinstance(statements, dict) or not statements
                or not isinstance(spec_sha, str) or re.fullmatch(r"[0-9a-f]{64}", spec_sha, re.ASCII) is None
                or any(not isinstance(k, str)
                       or re.fullmatch(r"State::[A-Za-z_][A-Za-z0-9_]*", k, re.ASCII) is None
                       or not isinstance(v, str)
                       or re.fullmatch(r"[0-9a-f]{64}", v, re.ASCII) is None
                       for k, v in statements.items())):
            raise ValueError(f"malformed Spock obligation statements for {unit_id}")
    return parsed


def changed_spock_obligation_domains(before, after, layers):
    if before is None or after is None:
        return None
    for unit_id, old_model in before.items():
        if unit_id not in after:
            raise ValueError(f"removed pinned Spock model {unit_id}")
        if after[unit_id]["model"] != old_model["model"]:
            raise ValueError(f"changed pinned Spock model name for {unit_id}")
        if old_model["obligation_statements"].keys() - after[unit_id]["obligation_statements"].keys():
            raise ValueError(f"removed pinned Spock obligation from {unit_id}")
    units = set(before) | set(after)
    changed = {unit_id for unit_id in units if before.get(unit_id) != after.get(unit_id)}
    result = set()
    for unit_id in units:
        owners = {name for name, layer in layers.items() if unit_id in layer["units"]}
        if len(owners) != 1:
            raise ValueError(f"Spock obligation unit has missing or ambiguous domain owner {unit_id}")
        if unit_id in changed:
            result.update(owners)
    return result


def parse_obligations(source):
    def unique_pairs(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"duplicate Verus obligation key {key}")
            result[key] = value
        return result
    parsed = json.loads(source, object_pairs_hook=unique_pairs)
    if not isinstance(parsed, dict) or not parsed:
        raise ValueError("empty or malformed Verus obligation registry")
    for module, obligations in parsed.items():
        if (not isinstance(module, str) or not module.endswith(".rs") or not isinstance(obligations, dict)
                or not obligations or any(not name or name.strip() != name or not isinstance(contract, str)
                                          or not contract or contract.strip() != contract
                                          for name, contract in obligations.items())):
            raise ValueError(f"malformed Verus obligation module {module}")
    return parsed


def retired_units(contracts):
    return {unit for record in contracts.get("retired", {}).values() for unit in record.get("units", [])}


def changed_obligation_domains(before, after, layers, retired=frozenset()):
    if before is None or after is None:
        return None
    for module, pins in before.items():
        replacement = RETIRED_DUPLICATE_VERUS_MODULES.get(module)
        target = after.get(module) if module in after else (after.get(replacement) if replacement else None)
        if target is None and module in retired:
            continue
        if target is None or pins.keys() - target.keys():
            raise ValueError(f"removed named Verus obligation from {module}")
    changed = set()
    for module in set(before) | set(after):
        if before.get(module) != after.get(module):
            target = module if module in after else RETIRED_DUPLICATE_VERUS_MODULES.get(module, module)
            changed.add(target)
    result = set()
    for module in set(after):
        owners = {name for name, layer in layers.items() if module in layer["units"]}
        if len(owners) != 1:
            raise ValueError(f"Verus obligation module has missing or ambiguous domain owner {module}")
        if module in changed:
            result.update(owners)
    return result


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


LEAN_META = frozenset({
    "macro", "macro_rules", "syntax", "declare_syntax_cat", "elab", "elab_rules",
    "notation", "prefix", "infix", "infixl", "infixr", "postfix",
    "initialize", "builtin_initialize", "run_cmd", "run_meta",
    "builtin_syntax", "builtin_elab", "builtin_macro", "builtin_macro_rules",
})

LEAN_COMMANDS = LEAN_META | frozenset({
    "theorem", "lemma", "def", "abbrev", "axiom", "opaque", "structure",
    "inductive", "coinductive", "class", "instance", "example", "constant",
    "mutual", "deriving", "where", "private", "protected", "noncomputable",
    "partial", "unsafe", "scoped", "local", "nonrec", "public", "meta",
    "module", "import", "prelude", "namespace", "section", "end", "open",
    "export", "variable", "variables", "universe", "universes", "attribute",
    "set_option", "include", "omit", "simproc", "dsimproc", "builtin_simproc",
    "builtin_dsimproc", "register_simp_attr", "seal", "unseal", "add_decl_doc",
    "gen_injective_theorems", "recommended_spelling", "deprecated",
    "irreducible_def", "binder_predicate", "command_rules", "tactic_rules",
    "termination_by", "decreasing_by",
})


def _lean_first_word(text):
    end = 0
    while end < len(text) and text[end].isascii() and (text[end].isalnum() or text[end] == "_"):
        end += 1
    return text[:end]


def _is_lean_command(trimmed):
    return trimmed.startswith(("#", "@[", "}")) or _lean_first_word(trimmed) in LEAN_COMMANDS


def _lean_contract(source):
    if "\r" in source or any(
            "--" in line or "/-" in line or "-/" in line
            or _lean_first_word(line.lstrip()) in LEAN_META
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
            stripped = lines[cursor].rstrip()
            if stripped.endswith(":= by"):
                signature_end = cursor
                break
            if stripped.endswith((":=", ":= {")):
                break
            next_line = cursor + 1
            if (next_line >= len(lines)
                    or not lines[next_line].startswith(" ")
                    or _is_lean_command(lines[next_line].lstrip(" "))):
                break
            cursor = next_line
        if signature_end is None:
            result.append(lines[index])
            index += 1
            continue
        result.extend(lines[index:signature_end + 1])
        index = signature_end + 1
        body_indent = None
        while index < len(lines):
            line = lines[index]
            if not line.strip():
                if "\t" in line:
                    return None
                index += 1
                continue
            if line.startswith("\t"):
                return None
            indent = len(line) - len(line.lstrip(" "))
            if indent == 0:
                break
            if indent < 2:
                return None
            if body_indent is None:
                body_indent = indent
            elif indent < body_indent:
                return None
            trimmed = line[indent:]
            if trimmed.startswith("\t") or _is_lean_command(trimmed):
                return None
            index += 1
        if body_indent is None:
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
    old_obligations = previous_json(base, OBLIGATIONS)
    current_obligations = parse_obligations((ROOT / OBLIGATIONS).read_text())
    changed_obligations = changed_obligation_domains(
        old_obligations, current_obligations, contracts["layers"], retired_units(contracts))
    old_spock = previous_spock_obligations(base, SPOCK_OBLIGATIONS)
    current_spock = parse_spock_obligations((ROOT / SPOCK_OBLIGATIONS).read_text())
    changed_spock = changed_spock_obligation_domains(old_spock, current_spock, contracts["layers"])
    touched = set(git("diff", "--name-only", "--no-renames", "-z", base, "HEAD", "--").split("\0")) - {""}
    local = set()
    outside = set()
    for path in touched - {SPEC, LINKS, REVIEW, OBLIGATIONS, SPOCK_OBLIGATIONS}:
        impacted = path_domains(path, contracts, interfaces, domains)
        local.update(impacted)
        if not impacted or path == str(POLICY.relative_to(ROOT)):
            outside.add(path)
    if plan["outside_ownership"] != sorted(outside):
        raise ValueError("unaccounted input outside domain ownership")
    full = bool(REVIEW in touched or outside or old is None or old_interfaces is None
                or old_obligations is None or old_spock is None or any(
        old.get(k, {}) != contracts.get(k, {})
        for k in ("profiles", "observers", "mediation")))
    if plan["full_review"] is not full:
        raise ValueError("wrong full-review decision")
    if full:
        expected = set(domains), set(links), set(features)
    else:
        expected = incremental(plan, old, old_interfaces, contracts, interfaces, local, features, touched,
                               obligation_domains=changed_obligations,
                               spock_obligation_domains=changed_spock, domains=domains)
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


def proof_input_domains(path, interfaces):
    result = set()
    links = interfaces.get("links", {})
    for name, files in interfaces.get("proof_inputs", {}).items():
        if path not in files:
            continue
        if name in links:
            result.update(filter(None, name.split("->")))
        else:
            result.add(name)
    return result


def static_path_domains(path, contracts, interfaces):
    result = proof_input_domains(path, interfaces)
    if primary := owner(interfaces["owners"], path):
        result.add(primary)
    for name, layer in contracts["layers"].items():
        if path in layer["sources"] or path in layer["units"]:
            result.add(name)
    return result


def path_domains(path, contracts, interfaces, domains=None):
    result = static_path_domains(path, contracts, interfaces)
    if domains is not None:
        result.update(key for key, domain in domains.items() if path in domain["inputs"])
    return result


def incremental(plan, old, before, contracts, current, local, features, touched,
                read_pair=lean_pair, obligation_domains=(), spock_obligation_domains=(), domains=None):
    edges, changed, boundaries = set(), set(), set()
    if obligation_domains is None:
        raise ValueError("missing prior Verus obligation registry")
    if spock_obligation_domains is None:
        raise ValueError("missing prior Spock obligation registry")
    if obligation_domains:
        if OBLIGATIONS not in touched or OBLIGATIONS not in set(plan["boundary_changes"]):
            raise ValueError("changed Verus contracts need a boundary review")
        boundaries.update(obligation_domains)
    if spock_obligation_domains:
        if SPOCK_OBLIGATIONS not in touched or SPOCK_OBLIGATIONS not in set(plan["boundary_changes"]):
            raise ValueError("changed Spock obligations need a boundary review")
        boundaries.update(spock_obligation_domains)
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
    allowed_paths = (
        touched
        - {SPEC, LINKS, REVIEW}
        - ({OBLIGATIONS} if not obligation_domains else set())
        - ({SPOCK_OBLIGATIONS} if not spock_obligation_domains else set())
    ) | moved
    if not moved <= paths <= allowed_paths:
        raise ValueError("invalid paths in boundary changes")
    proof_bindings = before.get("proof_inputs", {})
    lean_boundaries = set()
    lean_private = set()
    required_boundaries = set()
    for path in touched - {SPEC, LINKS, REVIEW, OBLIGATIONS, SPOCK_OBLIGATIONS}:
        old_static = static_path_domains(path, old, before)
        current_static = static_path_domains(path, contracts, current)
        referenced = path_domains(path, contracts, current, domains) | old_static
        if not referenced:
            continue
        bound_owners = {name for name, files in proof_bindings.items() if path in files}
        bound_owners.update(name for name, files in current.get("proof_inputs", {}).items() if path in files)
        binding_changed = any(proof_bindings.get(name) != current.get("proof_inputs", {}).get(name)
                              for name in bound_owners)
        same_domains = old_static == current_static and not binding_changed
        if path.endswith(".lean"):
            private = (
                bool(bound_owners)
                and owner(old_owners, path) is None
                and owner(owners, path) is None
                and same_domains
                and private_lean_change(*read_pair(plan["base"], path))
            )
            if private:
                lean_private.add(path)
            else:
                lean_boundaries.add(path)
            continue
        if path.endswith(".rs") and owner(owners, path) is not None:
            deleted = domains is not None and not any(path in domain["inputs"] for domain in domains.values())
            if owner(old_owners, path) != owner(owners, path) or not same_domains or deleted:
                required_boundaries.add(path)
            continue
        required_boundaries.add(path)
    if not lean_boundaries <= paths or lean_private & paths:
        raise ValueError("Lean proof boundary classification differs from the impact plan")
    if not required_boundaries <= paths:
        raise ValueError("non-private input missing from boundary changes")
    for path in paths:
        if path in {OBLIGATIONS, SPOCK_OBLIGATIONS}:
            continue
        boundaries.update(path_domains(path, contracts, current, domains))
        boundaries.update(static_path_domains(path, old, before))
    local.update(boundaries)
    public = set()
    for name, layer in contracts["layers"].items():
        prior = old["layers"].get(name, {})
        if any(layer[k] != prior.get(k) for k in ("requires", "laws")):
            public.add(name)
        if name in public or any(layer.get(k) != prior.get(k) for k in ("units", "sources", "callers")):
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
